//! The bundled `chro` command's registration as shared UI shows it. The
//! host probes, registers and removes it (`Lifecycle::ProbeCli`,
//! `RegisterCli`, `UnregisterCli`) and reports a [`CliStatusResult`] as the
//! `cli_status` native result.

use serde::{Deserialize, Serialize};

/// Operation name of the host results this module describes.
pub const CLI_STATUS: &str = "cli_status";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    NotInstalled,
    Installed,
    /// A chro-owned command exists but points at a different chro build
    /// (older bundle, moved app, dev target). Reinstalling repairs it.
    Stale,
    /// Something that is not a chro launcher owns the command name. Never
    /// touched automatically.
    Conflict,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    Symlink,
    PathEntry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliInstallStatus {
    pub platform: String,
    pub command_name: String,
    pub command_path: Option<String>,
    pub path_directory: Option<String>,
    /// Whether `path_directory` is on the PATH of the user's login shell, i.e.
    /// whether a freshly opened terminal will find the command.
    pub path_configured: bool,
    /// Whether registering would need administrator rights (the command
    /// directory, or its nearest existing ancestor, is not writable). Lets the
    /// UI register silently when it can and ask first when a prompt would show.
    pub needs_elevation: bool,
    pub launcher_path: Option<String>,
    pub install_method: Option<InstallMethod>,
    pub supported: bool,
    pub state: InstallState,
    /// Where the installed command currently points (symlink target).
    pub current_target: Option<String>,
    pub detail: Option<String>,
}

/// What a registration job did and how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliStatusResult {
    /// `None` for a probe, `Some(true)` to register, `Some(false)` to remove.
    pub action: Option<bool>,
    pub result: Result<CliInstallStatus, String>,
}
