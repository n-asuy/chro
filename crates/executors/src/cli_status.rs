//! Resolve each agent CLI to a path + version for the "CLI status" UI surface.
//!
//! This is the read-only diagnostics counterpart to [`crate::cli_resolver`]:
//! it resolves the binary the same way an execution would, then runs
//! `<cli> --version` so the desktop can show which build is actually on PATH.
//! Surfacing this is the direct fix for silent version drift (a stale binary
//! shadowing the intended one), which has produced hard-to-diagnose failures.

use std::time::Duration;

use serde::Serialize;
use ts_rs::TS;

use crate::cli_manifest::CliManifest;
use crate::cli_resolver::{ResolutionSource, resolve_cli};
use crate::{
    command::CommandParts,
    env::EnvPolicy,
    spawn::{StdioPlan, spawn_agent},
};

/// Max time to wait for a `--version` probe before giving up.
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Status of a single agent CLI: where it resolved and what version it reports.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "cli-status.ts")]
pub struct CliStatus {
    /// Manifest name, e.g. `"claude"`, `"codex"`, `"pi"`, `"gemini"`, `"grok"`.
    pub name: String,
    /// Whether a binary was resolved at all.
    pub found: bool,
    /// Absolute resolved path, when found.
    pub path: Option<String>,
    /// Human-readable locator for how it resolved.
    pub source: Option<String>,
    /// Raw first line of `<cli> --version`, when the probe succeeded.
    pub version: Option<String>,
    /// Install hint from the manifest, shown when the CLI is missing.
    pub install_hint: String,
}

fn source_label(source: &ResolutionSource) -> String {
    match source {
        ResolutionSource::EnvOverride { env_name } => format!("${env_name}"),
        ResolutionSource::UnderHome(rel) => format!("~/{rel}"),
        ResolutionSource::Absolute(abs) => (*abs).to_string(),
        ResolutionSource::Path { name } => (*name).to_string(),
    }
}

/// Resolve one manifest and probe its version. Never errors: a missing binary
/// or a failed probe is reported as absent/`None`, not a hard failure.
pub async fn probe_cli(manifest: &'static CliManifest) -> CliStatus {
    let mut status = CliStatus {
        name: manifest.name.to_string(),
        found: false,
        path: None,
        source: None,
        version: None,
        install_hint: manifest.install_hint.to_string(),
    };

    let Some(resolved) = resolve_cli(manifest).await else {
        return status;
    };

    status.found = true;
    status.path = Some(resolved.path.to_string_lossy().into_owned());
    status.source = Some(source_label(&resolved.source));
    status.version = probe_version(&resolved.path).await;
    status
}

async fn probe_version(path: &std::path::Path) -> Option<String> {
    let query = async {
        spawn_agent(
            CommandParts::new(
                path.to_string_lossy().into_owned(),
                vec!["--version".into()],
            ),
            None,
            EnvPolicy::helper(),
            StdioPlan::output(),
        )
        .await
        .ok()?
        .wait_with_output()
        .await
        .ok()
    };
    let output = tokio::time::timeout(VERSION_PROBE_TIMEOUT, query)
        .await
        .ok()??;

    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    };
    let first_line = text.lines().next()?.trim();
    if first_line.is_empty() {
        None
    } else {
        Some(first_line.to_string())
    }
}

/// Probe every known agent CLI concurrently.
pub async fn probe_all_agent_clis() -> Vec<CliStatus> {
    futures::future::join_all(
        crate::agent_spec::AGENT_SPECS
            .iter()
            .map(|spec| probe_cli(spec.manifest)),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_label_omits_wrappers_for_home_and_absolute_paths() {
        assert_eq!(
            source_label(&ResolutionSource::UnderHome(".local/bin/claude")),
            "~/.local/bin/claude"
        );
        assert_eq!(
            source_label(&ResolutionSource::Absolute("/opt/homebrew/bin/codex")),
            "/opt/homebrew/bin/codex"
        );
    }

    #[test]
    fn source_label_omits_wrappers_for_env_and_path_sources() {
        assert_eq!(
            source_label(&ResolutionSource::EnvOverride {
                env_name: "CLAUDE_BIN"
            }),
            "$CLAUDE_BIN"
        );
        assert_eq!(source_label(&ResolutionSource::Path { name: "pi" }), "pi");
    }
}
