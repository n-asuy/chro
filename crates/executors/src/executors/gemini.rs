//! Gemini CLI agent implementation.
//!
//! Gemini runs headlessly via `--prompt --output-format stream-json`. The CLI
//! reads the prompt from stdin, streams one JSON event per line on stdout and
//! exits when the turn ends, so the process lifecycle is the same as Claude
//! Code's `--print` mode. Sessions are resumed with `--resume <session id>`;
//! the CLI has no fork primitive, so follow-ups always continue the original
//! session and the agent does not advertise `SessionFork`.

pub mod normalize_logs;
pub mod protocol;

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
    },
    spawn::Invocation,
};

/// Returns the Gemini CLI config directory (`~/.gemini`).
pub fn gemini_home() -> Option<PathBuf> {
    cli_manifest::resolve_home(&cli_manifest::GEMINI)
}

/// Environment variables the CLI accepts an API key from; either one counts as
/// a configured credential.
const API_KEY_ENV_VARS: &[&str] = &["GEMINI_API_KEY", "GOOGLE_API_KEY"];

/// File the CLI writes after a Google account sign-in.
const OAUTH_CREDENTIALS_FILE: &str = "oauth_creds.json";

/// Gemini CLI agent configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
pub struct Gemini {
    /// Extra text appended to the prompt.
    #[serde(default)]
    pub append_prompt: AppendPrompt,

    /// Model id or CLI alias (`auto`, `pro`, `flash`, `flash-lite`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// Command overrides.
    #[serde(flatten)]
    #[ts(skip)]
    #[schemars(skip)]
    pub cmd: CmdOverrides,
}

/// Flags managed by the headless executor, including resume and fork.
pub(crate) const RESERVED_LAUNCH_FLAGS: &[&str] = &[
    "--prompt",
    "-p",
    "--output-format",
    "--approval-mode",
    "--model",
    "-m",
    "--resume",
    "-r",
];

impl Gemini {
    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        let mut builder = CommandBuilder::for_manifest(&cli_manifest::GEMINI).extend_params([
            // `--prompt` selects headless mode; the empty value keeps the
            // prompt itself on stdin, where the CLI appends it to its input.
            "--prompt",
            "",
            "--output-format",
            "stream-json",
            // Headless runs have no approval channel; mirror the other
            // executors' unattended defaults.
            "--approval-mode",
            "yolo",
        ]);

        if let Some(model) = &self.model {
            builder = builder.extend_params(["--model", model]);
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
        let builder = self.build_command_builder()?;
        let command_parts = match follow_up_args {
            Some(args) => builder.build_follow_up(args)?,
            None => builder.build_initial()?,
        };
        let Invocation {
            program: program_path,
            args,
        } = command_parts.into_resolved().await?;

        let prompt = self.append_prompt.combine_prompt(prompt);

        tracing::info!(
            program = %program_path.display(),
            args = ?args,
            current_dir = %current_dir.display(),
            is_follow_up = follow_up_args.is_some(),
            "[Gemini::spawn_internal] spawning headless gemini --prompt"
        );

        let mut process = process::tokio_command(&program_path);
        process
            .kill_on_drop(true)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .current_dir(current_dir)
            .args(&args);
        // Applied before profile variables so an explicit user override wins.
        for (key, value) in headless_harness_env() {
            process.env(key, value);
        }
        env.apply_to_command(&mut process);

        let mut child = process::group(&mut process).spawn()?;

        // Feed the prompt over stdin, then close it so the CLI sees EOF and
        // begins its turn (see the Claude executor for the rationale).
        let mut child_stdin = child.inner().stdin.take().ok_or_else(|| {
            ExecutorError::Io(std::io::Error::other("gemini process missing stdin"))
        })?;
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            if let Err(err) = child_stdin.write_all(prompt.as_bytes()).await {
                tracing::warn!("failed to write prompt to gemini stdin: {err}");
            }
            drop(child_stdin);
        });

        Ok(SpawnedChild {
            child: child.into(),
            exit_signal: None,
            cancel: None,
            stop_grace: None,
        })
    }
}

/// Fixed environment for headless execution, applied on every spawn before
/// profile overrides.
///
/// - `GEMINI_CLI_TRUST_WORKSPACE`: the CLI's folder-trust gate has no prompt
///   to fall back to in headless mode and aborts the run (exit code 55) when a
///   workspace such as a fresh worktree is not yet trusted. This is the CLI's
///   own documented bypass, equivalent to `--skip-trust`.
/// - `NO_COLOR`: keep stream output free of ANSI noise.
fn headless_harness_env() -> &'static [(&'static str, &'static str)] {
    &[("GEMINI_CLI_TRUST_WORKSPACE", "true"), ("NO_COLOR", "1")]
}

#[async_trait]
impl StandardCodingAgentExecutor for Gemini {
    fn use_approvals(&mut self, _approvals: Arc<dyn ExecutorApprovalService>) {}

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
        _reset_to_message_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let args = vec!["--resume".to_string(), session_id.to_string()];
        let env = env.clone().with_profile(&self.cmd);
        self.spawn_internal(current_dir, prompt, &env, Some(&args))
            .await
    }

    fn normalize_logs(&self, msg_store: Arc<MsgStore>, worktree_path: &Path) {
        normalize_logs::normalize_logs(msg_store, worktree_path);
    }

    fn replay_log_entries(&self, entries: &[LogEntry], worktree_path: &Path) -> Vec<LogEntry> {
        normalize_logs::replay_log_entries(entries, worktree_path)
    }

    /// MCP servers live under `mcpServers` in the CLI's user settings file.
    fn default_mcp_config_path(&self) -> Option<PathBuf> {
        gemini_home().map(|home| home.join("settings.json"))
    }

    async fn get_availability_info(&self) -> AvailabilityInfo {
        let Some(home) = gemini_home() else {
            return AvailabilityInfo::NotFound;
        };

        if let Some(timestamp) = modified_unix_seconds(&home.join(OAUTH_CREDENTIALS_FILE)) {
            return AvailabilityInfo::LoginDetected {
                last_auth_timestamp: timestamp,
            };
        }

        if api_key_in_env() {
            // An env-provided key has no sign-in moment to date it by.
            return AvailabilityInfo::LoginDetected {
                last_auth_timestamp: 0,
            };
        }

        if home.exists() {
            AvailabilityInfo::InstallationFound
        } else {
            AvailabilityInfo::NotFound
        }
    }
}

fn api_key_in_env() -> bool {
    API_KEY_ENV_VARS
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|value| !value.trim().is_empty()))
}

fn modified_unix_seconds(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(gemini: &Gemini) -> Vec<String> {
        gemini
            .build_command_builder()
            .unwrap()
            .params
            .unwrap_or_default()
    }

    #[test]
    fn every_flag_chro_passes_is_reserved() {
        let agent = Gemini {
            model: Some("test-model".into()),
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
    fn command_builder_uses_headless_stream_json_with_stdin_prompt() {
        let params = params(&Gemini::default());
        assert!(params.windows(2).any(|w| w == ["--prompt", ""]));
        assert!(
            params
                .windows(2)
                .any(|w| w == ["--output-format", "stream-json"])
        );
        assert!(params.windows(2).any(|w| w == ["--approval-mode", "yolo"]));
        assert!(!params.iter().any(|p| p == "--model"));
    }

    #[test]
    fn command_includes_model_override() {
        let gemini = Gemini {
            model: Some("pro".to_string()),
            ..Gemini::default()
        };
        let params = params(&gemini);
        assert!(params.windows(2).any(|w| w == ["--model", "pro"]));
    }

    #[test]
    fn follow_up_resumes_session_by_id() {
        let parts = Gemini::default()
            .build_command_builder()
            .unwrap()
            .build_follow_up(&["--resume".to_string(), "sess-1".to_string()])
            .unwrap();
        let rendered = format!("{parts:?}");
        assert!(rendered.contains("\"--resume\", \"sess-1\""), "{rendered}");
    }

    #[test]
    fn headless_env_trusts_workspace() {
        let env: std::collections::HashMap<&str, &str> =
            headless_harness_env().iter().copied().collect();
        assert_eq!(env.get("GEMINI_CLI_TRUST_WORKSPACE"), Some(&"true"));
        assert_eq!(env.get("NO_COLOR"), Some(&"1"));
    }
}
