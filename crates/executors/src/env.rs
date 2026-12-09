use std::{collections::HashMap, path::PathBuf};

use tokio::process::Command;

use crate::command::CmdOverrides;

/// The session's name, given to every agent chro starts.
pub const SESSION_ENV: &str = "CHRO_SESSION";
/// This turn's credential, which the `chro` CLI presents to the server.
pub const SESSION_TOKEN_ENV: &str = "CHRO_SESSION_TOKEN";
/// The runtime file of the server that started the agent, inherited from it.
pub const RUNTIME_FILE_ENV: &str = "CHRO_RUNTIME_FILE";

/// The variables that tie a process to one chro session. A process that
/// serves several sessions or outlives this one (Hermes' shared gateway)
/// must not carry them: its tools would act as this session, and the session
/// sweeper, which claims processes by these markers, would stop it with the
/// session.
pub const SESSION_IDENTITY_ENV: [&str; 4] = [
    SESSION_ENV,
    SESSION_TOKEN_ENV,
    RUNTIME_FILE_ENV,
    "CHRO_SERVER_INSTANCE",
];

/// Repository context for executor operations.
#[derive(Debug, Clone, Default)]
pub struct RepoContext {
    pub workspace_root: PathBuf,
    /// Names of repositories in the workspace (subdirectory names).
    pub repo_names: Vec<String>,
}

impl RepoContext {
    pub fn new(workspace_root: PathBuf, repo_names: Vec<String>) -> Self {
        Self {
            workspace_root,
            repo_names,
        }
    }
}

/// Environment variables and runtime context injected into executor processes.
#[derive(Debug, Clone)]
pub struct ExecutionEnv {
    pub vars: HashMap<String, String>,
    pub repo_context: RepoContext,
    pub commit_reminder: bool,
    pub commit_reminder_prompt: String,
}

impl ExecutionEnv {
    pub fn new(
        repo_context: RepoContext,
        commit_reminder: bool,
        commit_reminder_prompt: String,
    ) -> Self {
        Self {
            vars: HashMap::new(),
            repo_context,
            commit_reminder,
            commit_reminder_prompt,
        }
    }

    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
    }

    pub fn merge(&mut self, other: &HashMap<String, String>) {
        self.vars
            .extend(other.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    pub fn with_overrides(mut self, overrides: &HashMap<String, String>) -> Self {
        self.merge(overrides);
        self
    }

    pub fn with_profile(self, cmd: &CmdOverrides) -> Self {
        if let Some(ref profile_env) = cmd.env {
            self.with_overrides(profile_env)
        } else {
            self
        }
    }

    pub fn apply_to_command(&self, command: &mut Command) {
        for (key, value) in &self.vars {
            command.env(key, value);
        }
        command.env_remove("CHRO_API_TOKEN");
        command.env_remove("CHRO_OWNER_TOKEN");
    }

    /// Apply the variables to a command that may start a process shared
    /// across sessions: chro's session identity is neither passed on nor
    /// inherited from this server's own environment.
    pub fn apply_to_shared_process_command(&self, command: &mut Command) {
        for (key, value) in &self.vars {
            if !SESSION_IDENTITY_ENV.contains(&key.as_str()) {
                command.env(key, value);
            }
        }
        command.env_remove("CHRO_API_TOKEN");
        command.env_remove("CHRO_OWNER_TOKEN");
        for key in SESSION_IDENTITY_ENV {
            command.env_remove(key);
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.vars.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        self.vars.get(key)
    }
}

#[cfg(test)]
mod shared_process_tests {
    use super::*;

    #[test]
    fn a_shared_process_gets_no_session_identity() {
        let mut env = ExecutionEnv::new(RepoContext::default(), false, String::new());
        env.insert(SESSION_ENV, "fix-login");
        env.insert(SESSION_TOKEN_ENV, "secret");
        env.insert("NO_COLOR", "1");

        let mut command = process::tokio_command("true");
        command.env(RUNTIME_FILE_ENV, "/data/chro/runtime.json");
        env.apply_to_shared_process_command(&mut command);

        let envs: std::collections::HashMap<_, _> = command
            .as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_owned()),
                )
            })
            .collect();
        assert_eq!(envs.get("NO_COLOR"), Some(&Some("1".into())));
        for key in SESSION_IDENTITY_ENV {
            // Removed: `None` means unset in the child, not inherited.
            assert_eq!(envs.get(key), Some(&None), "{key} must be removed");
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[tokio::test]
    #[cfg(unix)]
    async fn agent_cannot_inherit_or_override_sidecar_credential() {
        let mut env = ExecutionEnv::new(RepoContext::default(), false, String::new());
        env.insert("CHRO_API_TOKEN", "profile-token");
        env.insert("CHRO_SESSION_TOKEN", "turn-token");
        let mut command = process::tokio_command("/bin/sh");
        command.env("CHRO_API_TOKEN", "inherited-token");
        command.args([
            "-c",
            "printf '%s:%s' \"${CHRO_API_TOKEN-unset}\" \"$CHRO_SESSION_TOKEN\"",
        ]);
        env.apply_to_command(&mut command);
        let output = command.output().await.unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "unset:turn-token"
        );
    }
}
