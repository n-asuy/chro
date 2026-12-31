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
        self.vars.extend(
            other
                .iter()
                .filter(|(k, _)| {
                    // A profile must never select another session's guest mounts.
                    !crate::spawn::cloud_guest() || k.as_str() != SESSION_ENV
                })
                .map(|(k, v)| (k.clone(), v.clone())),
        );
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

    pub fn contains_key(&self, key: &str) -> bool {
        self.vars.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        self.vars.get(key)
    }
}

/// Environment at the executor process boundary. Only a session process may
/// receive the server routing markers and explicitly supplied session identity.
/// Owner credentials never cross this boundary, including when a profile
/// attempts to supply them.
#[derive(Debug, Clone, Default)]
pub struct EnvPolicy {
    #[cfg(unix)]
    guest_session: Option<String>,
    vars: HashMap<String, String>,
    session_identity: bool,
    remove_inherited: Vec<String>,
    remove_prefixes: Vec<String>,
}

impl EnvPolicy {
    pub fn session(env: &ExecutionEnv) -> Self {
        let mut vars: HashMap<String, String> = [RUNTIME_FILE_ENV, "CHRO_SERVER_INSTANCE"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok().map(|value| (key.into(), value)))
            .collect();
        vars.extend(env.vars.clone());
        Self {
            #[cfg(unix)]
            guest_session: env.get(SESSION_ENV).cloned(),
            vars,
            session_identity: true,
            ..Self::default()
        }
    }

    pub fn shared(env: &ExecutionEnv) -> Self {
        Self {
            #[cfg(unix)]
            guest_session: env.get(SESSION_ENV).cloned(),
            vars: env.vars.clone(),
            ..Self::default()
        }
    }

    pub fn helper() -> Self {
        Self::default()
    }

    #[cfg(unix)]
    pub(crate) fn guest_session(&self) -> Option<&str> {
        self.guest_session.as_deref()
    }

    /// Only explicit harness settings, never the server's environment.
    #[cfg(unix)]
    pub(crate) fn guest_env(&self) -> Vec<String> {
        let mut env = vec![
            "PATH=/usr/local/bin:/usr/bin:/bin".into(),
            "HOME=/home/chro".into(),
            "TMPDIR=/tmp".into(),
            "LANG=C.UTF-8".into(),
            "CHROME_USER_DATA_DIR=/browser".into(),
        ];
        for key in [
            "TERM",
            "NO_COLOR",
            "NODE_NO_WARNINGS",
            "MCP_TOOL_TIMEOUT",
            "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS",
        ] {
            if let Some(value) = self.vars.get(key)
                && value.len() <= 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                env.push(format!("{key}={value}"));
            }
        }
        env
    }

    /// Harness defaults yield to explicit profile settings.
    pub fn defaults(mut self, vars: &[(&str, &str)]) -> Self {
        for (key, value) in vars {
            self.vars
                .entry((*key).into())
                .or_insert_with(|| (*value).into());
        }
        self
    }

    pub fn set(mut self, key: &str, value: impl Into<String>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }

    pub fn without_inherited(mut self, key: &str) -> Self {
        self.remove_inherited.push(key.into());
        self
    }

    pub fn without_inherited_prefix(mut self, prefix: &str) -> Self {
        self.remove_prefixes.push(prefix.into());
        self
    }

    pub(crate) fn apply(&self, command: &mut Command) {
        for key in SESSION_IDENTITY_ENV {
            command.env_remove(key);
        }
        for key in &self.remove_inherited {
            command.env_remove(key);
        }
        for (key, _) in std::env::vars_os() {
            if self
                .remove_prefixes
                .iter()
                .any(|prefix| key.to_string_lossy().starts_with(prefix))
            {
                command.env_remove(key);
            }
        }
        for (key, value) in &self.vars {
            if ["CHRO_API_TOKEN", "CHRO_OWNER_TOKEN"]
                .iter()
                .any(|credential| credential.eq_ignore_ascii_case(key))
            {
                continue;
            }
            if self.session_identity
                || !SESSION_IDENTITY_ENV
                    .iter()
                    .any(|identity| identity.eq_ignore_ascii_case(key))
            {
                command.env(key, value);
            }
        }
        command.env_remove("CHRO_API_TOKEN");
        command.env_remove("CHRO_OWNER_TOKEN");
    }
}
