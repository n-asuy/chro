//! Shell integration hooks. The login-shell environment probe is modeled here
//! so terminals can reuse the user's real `PATH`/env, but the capture itself is
//! a background concern (it can take seconds) and never blocks the first window.

use std::collections::BTreeMap;

/// Snapshot of the environment captured from a login shell.
#[derive(Debug, Clone, Default)]
pub struct CapturedEnv {
    pub vars: BTreeMap<String, String>,
}

impl CapturedEnv {
    /// Fallback used when the login-shell probe times out or is disabled: the
    /// process environment we already have.
    pub fn from_process() -> Self {
        Self {
            vars: std::env::vars().collect(),
        }
    }
}

/// Where a terminal sources its environment from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEnvSource {
    LoginShell,
    ProcessFallback,
}

#[derive(Debug, Clone, Default)]
pub struct ShellHooks {
    pub init_commands: Vec<String>,
}
