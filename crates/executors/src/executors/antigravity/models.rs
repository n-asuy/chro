//! The Antigravity models the signed-in account can use.
//!
//! The catalog is per account and changes server-side, so chro asks the CLI
//! (`agy models`) instead of shipping presets. Each model id names its
//! reasoning level (`gemini-4-neon-high`), which is why the picker offers no
//! separate effort control for this agent.

use std::{path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    cli_manifest,
    command::CommandBuilder,
    env::EnvPolicy,
    executors::ExecutorError,
    spawn::{StdioPlan, spawn_agent},
};

/// One selectable model: `value` is passed verbatim as `--model`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, TS)]
#[ts(export)]
pub struct AntigravityModelOption {
    pub value: String,
    pub label: String,
}

/// The listing is a network call; give up rather than stall the picker.
const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

/// Models the CLI offers, in its own order. The listing is a network call,
/// so the last one that succeeded stands in when the CLI is signed out or
/// cannot reach Google: the picker keeps its models and their names. Empty
/// when the CLI is missing or has never listed any: the picker then offers
/// only "Default" and the CLI runs its configured model.
pub async fn list_available_models() -> Vec<AntigravityModelOption> {
    let listed = match tokio::time::timeout(QUERY_TIMEOUT, query()).await {
        Ok(Ok(models)) => models,
        Ok(Err(ExecutorError::ExecutableNotFound { .. })) => return Vec::new(),
        Ok(Err(err)) => {
            tracing::warn!("agy model query failed: {err}");
            Vec::new()
        }
        Err(_) => {
            tracing::warn!("agy model query timed out");
            Vec::new()
        }
    };
    or_last_listed(listed, &settings::agent_config_dir().join(LAST_LISTED_FILE))
}

/// Where the last successful listing is kept, in chro's config directory.
const LAST_LISTED_FILE: &str = "antigravity-models.json";

/// A listing with models is recorded at `record` and returned; an empty one
/// (the query failed, or the CLI printed an error instead of rows) is
/// replaced by the recorded listing.
fn or_last_listed(
    listed: Vec<AntigravityModelOption>,
    record: &Path,
) -> Vec<AntigravityModelOption> {
    if listed.is_empty() {
        return std::fs::read(record)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
    }
    let written = serde_json::to_vec(&listed)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            if let Some(parent) = record.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(record, bytes)
        });
    if let Err(err) = written {
        tracing::warn!("recording the agy model listing failed: {err}");
    }
    listed
}

async fn query() -> Result<Vec<AntigravityModelOption>, ExecutorError> {
    let output = spawn_agent(
        CommandBuilder::for_manifest(&cli_manifest::ANTIGRAVITY)
            .extend_params(["models"])
            .build_initial()?,
        Some(&std::env::temp_dir()),
        EnvPolicy::helper().defaults(&[("NO_COLOR", "1")]),
        StdioPlan::output(),
    )
    .await?
    .wait_with_output()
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

    fn option(value: &str, label: &str) -> AntigravityModelOption {
        AntigravityModelOption {
            value: value.into(),
            label: label.into(),
        }
    }

    #[test]
    fn a_failed_listing_is_replaced_by_the_last_one_that_succeeded() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("config").join("models.json");
        let listed = vec![option("gemini-4-carbon-high", "Gemini Carbon (High)")];

        assert_eq!(or_last_listed(Vec::new(), &record), Vec::new());
        assert_eq!(or_last_listed(listed.clone(), &record), listed);
        assert_eq!(or_last_listed(Vec::new(), &record), listed);
    }

    #[test]
    fn a_new_listing_replaces_the_recorded_one() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("models.json");
        or_last_listed(vec![option("old", "Old")], &record);
        let current = vec![option("new", "New")];

        assert_eq!(or_last_listed(current.clone(), &record), current);
        assert_eq!(or_last_listed(Vec::new(), &record), current);
    }

    #[test]
    fn an_unreadable_record_lists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("models.json");
        std::fs::write(&record, b"{ not json").unwrap();

        assert_eq!(or_last_listed(Vec::new(), &record), Vec::new());
    }

    #[test]
    fn the_error_the_cli_prints_when_offline_lists_nothing() {
        // Recorded from `agy models` 1.6.1 with Google unreachable.
        let stdout =
            "Fetching available models...\nError: timed out waiting for available models\n";
        assert_eq!(parse_models(stdout), Vec::new());
    }

    #[test]
    fn a_row_without_label_uses_the_id() {
        assert_eq!(parse_models("x-model\t\n")[0].label, "x-model");
    }
}
