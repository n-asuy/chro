//! The Antigravity models the signed-in account can use.
//!
//! The catalog is per account and changes server-side, so chro asks the CLI
//! (`agy models`) instead of shipping presets. Each model id names its
//! reasoning level (`gemini-4-neon-high`), which is why the picker offers no
//! separate effort control for this agent.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{cli_manifest, command::CommandBuilder, executors::ExecutorError, spawn::Invocation};

/// One selectable model: `value` is passed verbatim as `--model`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, TS)]
#[ts(export)]
pub struct AntigravityModelOption {
    pub value: String,
    pub label: String,
}

/// The listing is a network call; give up rather than stall the picker.
const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

/// Models the CLI offers, in its own order. Empty when the CLI is missing,
/// signed out or unreachable: the picker then offers only "Default" and the
/// CLI runs its configured model.
pub async fn list_available_models() -> Vec<AntigravityModelOption> {
    match tokio::time::timeout(QUERY_TIMEOUT, query()).await {
        Ok(Ok(models)) => models,
        Ok(Err(err)) => {
            tracing::warn!("agy model query failed: {err}");
            Vec::new()
        }
        Err(_) => {
            tracing::warn!("agy model query timed out");
            Vec::new()
        }
    }
}

async fn query() -> Result<Vec<AntigravityModelOption>, ExecutorError> {
    let Invocation { program, args } = CommandBuilder::for_manifest(&cli_manifest::ANTIGRAVITY)
        .extend_params(["models"])
        .build_initial()?
        .into_resolved()
        .await?;
    let output = process::tokio_command(program)
        .args(&args)
        .current_dir(std::env::temp_dir())
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ExecutorError::Io(std::io::Error::other(
            stderr.trim().to_string(),
        )));
    }
    Ok(parse_models(&String::from_utf8_lossy(&output.stdout)))
}

/// `agy models` prints a progress line, then one `<id>\t<label>` row per model.
fn parse_models(stdout: &str) -> Vec<AntigravityModelOption> {
    stdout
        .lines()
        .filter_map(|line| {
            let (value, label) = line.split_once('\t')?;
            let (value, label) = (value.trim(), label.trim());
            (!value.is_empty()).then(|| AntigravityModelOption {
                value: value.to_string(),
                label: if label.is_empty() { value } else { label }.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_listing_and_skips_the_progress_line() {
        // Recorded from `agy models` 1.5.18.
        let stdout = "Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\n";
        assert_eq!(
            parse_models(stdout),
            vec![
                AntigravityModelOption {
                    value: "gemini-4-neon-high".into(),
                    label: "Gemini 4 Neon (High)".into(),
                },
                AntigravityModelOption {
                    value: "claude-opus-5-5-low".into(),
                    label: "Claude Opus 5.5 (Low)".into(),
                },
            ]
        );
    }

    #[test]
    fn a_row_without_label_uses_the_id() {
        assert_eq!(parse_models("x-model\t\n")[0].label, "x-model");
    }
}
