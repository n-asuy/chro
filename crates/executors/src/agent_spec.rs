//! Agent identity and CLI configuration metadata shared by every executor surface.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::{
    cli_manifest::{self, CliManifest},
    executors::{
        BaseAgentCapability, BaseCodingAgent, antigravity, claude, codex, gemini, grok, hermes, pi,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Toml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigRoot {
    AgentHome,
    UserHome,
    /// The global file lives in the user home by default, but follows an
    /// explicit config-home override.
    UserHomeWithOverride,
}

#[derive(Debug, Clone, Copy)]
pub struct McpLocation {
    pub format: ConfigFormat,
    pub root: ConfigRoot,
    pub relative_path: &'static str,
    pub servers_path: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpListFormat {
    StatusLines,
    CodexJson,
    GrokDoctor,
    AntigravityTable,
}

#[derive(Debug, Clone, Copy)]
pub struct McpProbe {
    pub args: &'static [&'static str],
    pub format: McpListFormat,
    pub trust_workspace: bool,
}

/// Persisted error-line shapes. Keep these stable so recorded runs still replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorDialect {
    Claude,
    Codex,
    Pi,
    Gemini,
    Acp { marker: &'static str },
}

impl ErrorDialect {
    pub const fn marker(self) -> Option<&'static str> {
        match self {
            Self::Acp { marker } => Some(marker),
            _ => None,
        }
    }

    pub fn line(self, message: &str) -> String {
        match self {
            Self::Claude => json!({
                "type": "result", "subtype": "error_during_execution", "is_error": true,
                "errors": [message], "result": message,
            }),
            Self::Codex => json!({"LaunchError": {"error": message}}),
            Self::Pi => json!({"chro_pi_error": {"message": message, "auth": false}}),
            Self::Gemini => json!({"type": "error", "severity": "error", "message": message}),
            Self::Acp { marker } => json!({marker: {"message": message}}),
        }
        .to_string()
    }
}

#[derive(Debug)]
pub struct AgentSpec {
    pub agent: BaseCodingAgent,
    /// Includes the config-home override and default directory used by the CLI.
    pub manifest: &'static CliManifest,
    pub capabilities: &'static [BaseAgentCapability],
    pub runs_in_cloud: bool,
    pub supports_question_tool: bool,
    pub reserved_launch_flags: &'static [&'static str],
    pub mcp: Option<McpLocation>,
    pub mcp_probe: Option<McpProbe>,
    pub error_dialect: ErrorDialect,
}

impl AgentSpec {
    pub const fn for_agent(agent: BaseCodingAgent) -> &'static Self {
        &AGENT_SPECS[agent as usize]
    }

    pub fn config_home(&self) -> Option<PathBuf> {
        cli_manifest::resolve_home(self.manifest)
    }

    pub fn mcp_config_path(&self) -> Option<PathBuf> {
        let location = self.mcp?;
        let root = match location.root {
            ConfigRoot::AgentHome => self.config_home(),
            ConfigRoot::UserHome => dirs::home_dir(),
            ConfigRoot::UserHomeWithOverride => self
                .manifest
                .home_env
                .and_then(std::env::var_os)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(dirs::home_dir),
        }?;
        Some(root.join(location.relative_path))
    }

    pub fn error_line(&self, message: &str) -> String {
        self.error_dialect.line(message)
    }

    pub fn resolve_mcp_config_path(&self, override_path: Option<&Path>) -> Option<PathBuf> {
        override_path
            .map(Path::to_path_buf)
            .or_else(|| self.mcp_config_path())
    }
}

pub static AGENT_SPECS: [AgentSpec; 7] = [
    AgentSpec {
        agent: BaseCodingAgent::ClaudeCode,
        manifest: &cli_manifest::CLAUDE,
        capabilities: &[BaseAgentCapability::SessionFork],
        runs_in_cloud: true,
        supports_question_tool: true,
        reserved_launch_flags: claude::RESERVED_LAUNCH_FLAGS,
        mcp: Some(McpLocation {
            format: ConfigFormat::Json,
            root: ConfigRoot::UserHomeWithOverride,
            relative_path: ".claude.json",
            servers_path: &["mcpServers"],
        }),
        mcp_probe: Some(McpProbe {
            args: &["mcp", "list"],
            format: McpListFormat::StatusLines,
            trust_workspace: false,
        }),
        error_dialect: ErrorDialect::Claude,
    },
    AgentSpec {
        agent: BaseCodingAgent::Codex,
        manifest: &cli_manifest::CODEX,
        capabilities: &[
            BaseAgentCapability::SessionFork,
            BaseAgentCapability::SetupHelper,
        ],
        runs_in_cloud: true,
        supports_question_tool: false,
        reserved_launch_flags: codex::RESERVED_LAUNCH_FLAGS,
        mcp: Some(McpLocation {
            format: ConfigFormat::Toml,
            root: ConfigRoot::AgentHome,
            relative_path: "config.toml",
            servers_path: &["mcp_servers"],
        }),
        mcp_probe: Some(McpProbe {
            args: &["mcp", "list", "--json"],
            format: McpListFormat::CodexJson,
            trust_workspace: false,
        }),
        error_dialect: ErrorDialect::Codex,
    },
    AgentSpec {
        agent: BaseCodingAgent::Pi,
        manifest: &cli_manifest::PI,
        capabilities: &[BaseAgentCapability::SessionFork],
        runs_in_cloud: true,
        supports_question_tool: false,
        reserved_launch_flags: pi::RESERVED_LAUNCH_FLAGS,
        mcp: None,
        mcp_probe: None,
        error_dialect: ErrorDialect::Pi,
    },
    AgentSpec {
        agent: BaseCodingAgent::Gemini,
        manifest: &cli_manifest::GEMINI,
        capabilities: &[],
        runs_in_cloud: false,
        supports_question_tool: false,
        reserved_launch_flags: gemini::RESERVED_LAUNCH_FLAGS,
        mcp: Some(McpLocation {
            format: ConfigFormat::Json,
            root: ConfigRoot::AgentHome,
            relative_path: "settings.json",
            servers_path: &["mcpServers"],
        }),
        mcp_probe: Some(McpProbe {
            args: &["mcp", "list"],
            format: McpListFormat::StatusLines,
            trust_workspace: true,
        }),
        error_dialect: ErrorDialect::Gemini,
    },
    AgentSpec {
        agent: BaseCodingAgent::Grok,
        manifest: &cli_manifest::GROK,
        capabilities: &[BaseAgentCapability::SessionFork],
        runs_in_cloud: false,
        supports_question_tool: false,
        reserved_launch_flags: grok::RESERVED_LAUNCH_FLAGS,
        mcp: Some(McpLocation {
            format: ConfigFormat::Toml,
            root: ConfigRoot::AgentHome,
            relative_path: "config.toml",
            servers_path: &["mcp_servers"],
        }),
        mcp_probe: Some(McpProbe {
            args: &["mcp", "doctor"],
            format: McpListFormat::GrokDoctor,
            trust_workspace: false,
        }),
        error_dialect: ErrorDialect::Claude,
    },
    AgentSpec {
        agent: BaseCodingAgent::Antigravity,
        manifest: &cli_manifest::ANTIGRAVITY,
        capabilities: &[],
        runs_in_cloud: false,
        supports_question_tool: false,
        reserved_launch_flags: antigravity::RESERVED_LAUNCH_FLAGS,
        mcp: Some(McpLocation {
            format: ConfigFormat::Json,
            root: ConfigRoot::UserHome,
            relative_path: ".gemini/config/mcp_config.json",
            servers_path: &["mcpServers"],
        }),
        mcp_probe: Some(McpProbe {
            args: &["mcp", "list"],
            format: McpListFormat::AntigravityTable,
            trust_workspace: false,
        }),
        error_dialect: ErrorDialect::Acp {
            marker: "chro_antigravity_error",
        },
    },
    AgentSpec {
        agent: BaseCodingAgent::Hermes,
        manifest: &cli_manifest::HERMES,
        capabilities: &[BaseAgentCapability::SessionFork],
        runs_in_cloud: false,
        supports_question_tool: false,
        reserved_launch_flags: hermes::RESERVED_LAUNCH_FLAGS,
        mcp: None,
        mcp_probe: None,
        error_dialect: ErrorDialect::Acp {
            marker: "chro_hermes_error",
        },
    },
];

/// Execution metadata stays with the executors; identity stays in the contract.
pub trait AgentExecutionExt: Sized {
    fn spec(self) -> &'static AgentSpec;
    fn capabilities(self) -> Vec<BaseAgentCapability> {
        self.spec().capabilities.to_vec()
    }
    fn forks_sessions(self) -> bool {
        self.capabilities()
            .contains(&BaseAgentCapability::SessionFork)
    }
    fn runs_in_cloud(self) -> bool {
        self.spec().runs_in_cloud
    }
}

impl AgentExecutionExt for BaseCodingAgent {
    fn spec(self) -> &'static AgentSpec {
        AgentSpec::for_agent(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specifications_preserve_the_executor_contract() {
        let agents = [
            (
                BaseCodingAgent::ClaudeCode,
                "claude",
                "Claude Code",
                true,
                Some(ConfigFormat::Json),
            ),
            (
                BaseCodingAgent::Codex,
                "codex",
                "Codex",
                true,
                Some(ConfigFormat::Toml),
            ),
            (BaseCodingAgent::Pi, "pi", "Pi", true, None),
            (
                BaseCodingAgent::Gemini,
                "gemini",
                "Gemini CLI",
                false,
                Some(ConfigFormat::Json),
            ),
            (
                BaseCodingAgent::Grok,
                "grok",
                "Grok CLI",
                false,
                Some(ConfigFormat::Toml),
            ),
            (
                BaseCodingAgent::Antigravity,
                "agy",
                "Antigravity",
                false,
                Some(ConfigFormat::Json),
            ),
            (BaseCodingAgent::Hermes, "hermes", "Hermes", false, None),
        ];
        assert_eq!(
            AGENT_SPECS.len(),
            <crate::CodingAgent as strum::VariantNames>::VARIANTS.len()
        );
        for (index, spec) in AGENT_SPECS.iter().enumerate() {
            assert_eq!(spec.agent as usize, index);
        }
        assert_eq!(AGENT_SPECS.len(), agents.len());
        for (agent, command, name, cloud, format) in agents {
            let spec = agent.spec();
            assert_eq!(
                AGENT_SPECS
                    .iter()
                    .filter(|spec| spec.agent == agent)
                    .count(),
                1
            );
            assert_eq!(spec.manifest.command, command);
            assert_eq!(spec.agent.label(), name);
            assert_eq!(spec.runs_in_cloud, cloud);
            assert_eq!(spec.mcp.map(|location| location.format), format);
            assert_eq!(spec.mcp.is_some(), spec.mcp_probe.is_some());
        }
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;
    use crate::{
        StandardCodingAgentExecutor,
        profile::{ExecutorConfigs, ExecutorProfileId},
    };
    use log_types::LogEntry;

    #[test]
    fn error_lines_are_accepted_by_the_declared_dialect() {
        let configs = ExecutorConfigs::from_defaults();
        for spec in &AGENT_SPECS {
            let agent = configs
                .get_coding_agent(&ExecutorProfileId::new(spec.agent))
                .unwrap();
            let replay = agent.replay_log_entries(
                &[LogEntry::Stdout(spec.error_line("agent-spec-failure"))],
                Path::new("/tmp"),
            );
            assert!(replay.iter().any(|entry| matches!(entry, LogEntry::JsonPatch(value) if value.to_string().contains("agent-spec-failure"))), "{} must normalize its own error line", spec.agent.label());
        }
    }
}
