//! Executor profile management system.
//!
//! This module provides:
//! - `ExecutorConfigs`: Container for all executor configurations with caching
//! - `ExecutorProfileId`: Identifier for a specific executor + variant combination
//! - `ExecutorConfig`: Per-executor configuration with multiple variants

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    sync::RwLock,
};

use convert_case::{Case, Casing};
use futures::FutureExt;
use lazy_static::lazy_static;
use serde::{Deserialize, Deserializer, Serialize, de::Error as DeError};
use thiserror::Error;
use ts_rs::TS;

use crate::cli_manifest::CliManifest;
use crate::executors::claude::SpeedMode;
use crate::executors::codex::ReasoningEffort;
use crate::executors::{
    AvailabilityInfo, BaseCodingAgent, CodingAgent, StandardCodingAgentExecutor,
};

const PROJECT_ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// Names a debug build's asset directory. A debug build otherwise keeps its
/// assets in the source tree it was compiled from, a path that exists only
/// on the machine (or in the container) that built it. Release builds
/// ignore it.
pub const ASSET_DIR_ENV: &str = "CHRO_ASSET_DIR";

/// The asset directory of a debug build: [`ASSET_DIR_ENV`] when set,
/// otherwise `dev_assets` at the root of the source tree. The one place
/// this rule lives; the app config resolves its debug directory here too.
pub fn debug_asset_dir() -> PathBuf {
    debug_asset_dir_from(std::env::var_os(ASSET_DIR_ENV))
}

fn debug_asset_dir_from(override_dir: Option<std::ffi::OsString>) -> PathBuf {
    override_dir
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(PROJECT_ROOT).join("../../dev_assets"))
}

fn asset_dir() -> PathBuf {
    let path = if cfg!(debug_assertions) {
        debug_asset_dir()
    } else {
        dirs::data_dir()
            .expect("OS didn't give us a home directory")
            .join("com.chro-ai.chro")
    };

    if !path.exists() {
        let _ = fs::create_dir_all(&path);
    }

    path
}

fn profiles_path() -> PathBuf {
    asset_dir().join("profiles.json")
}

/// Canonical form for variant keys.
/// - "DEFAULT" is kept as-is
/// - Everything else is converted to SCREAMING_SNAKE_CASE
pub fn canonical_variant_key<S: AsRef<str>>(raw: S) -> String {
    let key = raw.as_ref();
    if key.eq_ignore_ascii_case("DEFAULT") {
        "DEFAULT".to_string()
    } else {
        key.to_case(Case::Snake).to_case(Case::ScreamingSnake)
    }
}

#[derive(Error, Debug)]
pub enum ProfileError {
    #[error("Built-in executor '{executor}' cannot be deleted")]
    CannotDeleteExecutor { executor: BaseCodingAgent },

    #[error("Built-in configuration '{executor}:{variant}' cannot be deleted")]
    CannotDeleteBuiltInConfig {
        executor: BaseCodingAgent,
        variant: String,
    },

    #[error("Validation error: {0}")]
    Validation(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Serde(#[from] serde_json::Error),

    #[error("No available executor profile")]
    NoAvailableExecutorProfile,
}

lazy_static! {
    static ref EXECUTOR_PROFILES_CACHE: RwLock<ExecutorConfigs> =
        RwLock::new(ExecutorConfigs::load());
}

const DEFAULT_PROFILES_JSON: &str = include_str!("../default_profiles.json");

/// Executor-centric profile identifier
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS, Hash, Eq)]
pub struct ExecutorProfileId {
    /// The executor type (e.g., "CLAUDE_CODE", "CODEX")
    #[serde(alias = "profile", deserialize_with = "de_base_coding_agent_kebab")]
    pub executor: BaseCodingAgent,
    /// Optional variant name (e.g., "PLAN", "APPROVALS")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// Optional per-request model override applied on top of the resolved variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort override (Codex, Claude Code and Grok).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Optional output-speed override (Claude Code fast mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedMode>,
}

fn de_base_coding_agent_kebab<'de, D>(de: D) -> Result<BaseCodingAgent, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(de)?;
    let norm = raw.replace('-', "_").to_ascii_uppercase();
    BaseCodingAgent::from_str(&norm)
        .map_err(|_| D::Error::custom(format!("unknown executor '{raw}' (normalized to '{norm}')")))
}

impl ExecutorProfileId {
    /// Create a new executor profile ID with default variant
    pub fn new(executor: BaseCodingAgent) -> Self {
        Self {
            executor,
            variant: None,
            model: None,
            reasoning_effort: None,
            speed: None,
        }
    }

    /// Apply the optional model / reasoning / speed overrides onto a resolved
    /// agent. Reasoning effort applies to Claude Code, Codex and Grok; pi takes
    /// only the model, its thinking level being its own setting.
    /// Antigravity takes only the model; its model ids name the reasoning level.
    /// Hermes takes none: its model is its own profile setting.
    fn apply_overrides(&self, agent: &mut CodingAgent) {
        match agent {
            CodingAgent::ClaudeCode(claude) => {
                if let Some(model) = &self.model {
                    claude.model = Some(model.clone());
                }
                if let Some(effort) = &self.reasoning_effort {
                    claude.effort = Some(effort.clone());
                }
                if let Some(speed) = &self.speed {
                    claude.speed = Some(*speed);
                }
            }
            CodingAgent::Codex(codex) => {
                if let Some(model) = &self.model {
                    codex.model = Some(model.clone());
                }
                if let Some(effort) = &self.reasoning_effort {
                    codex.model_reasoning_effort = Some(effort.clone());
                }
            }
            CodingAgent::Pi(pi) => {
                if let Some(model) = &self.model {
                    pi.model = Some(model.clone());
                }
            }
            CodingAgent::Gemini(gemini) => {
                if let Some(model) = &self.model {
                    gemini.model = Some(model.clone());
                }
            }
            CodingAgent::Grok(grok) => {
                if let Some(model) = &self.model {
                    grok.model = Some(model.clone());
                }
                if let Some(effort) = &self.reasoning_effort {
                    grok.reasoning_effort = Some(effort.clone());
                }
            }
            CodingAgent::Antigravity(agy) => {
                if let Some(model) = &self.model {
                    agy.model = Some(model.clone());
                }
            }
            CodingAgent::Hermes(_) => {}
        }
    }
}

impl std::fmt::Display for ExecutorProfileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.variant {
            Some(variant) => write!(f, "{}:{}", self.executor, variant),
            None => write!(f, "{}", self.executor),
        }
    }
}

impl Default for ExecutorProfileId {
    fn default() -> Self {
        Self::new(BaseCodingAgent::ClaudeCode)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS)]
pub struct ExecutorConfig {
    #[serde(flatten)]
    pub configurations: HashMap<String, CodingAgent>,
}

impl ExecutorConfig {
    /// Get variant configuration by name
    pub fn get_variant(&self, variant: &str) -> Option<&CodingAgent> {
        self.configurations.get(variant)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, TS)]
pub struct ExecutorConfigs {
    pub executors: HashMap<BaseCodingAgent, ExecutorConfig>,
}

impl ExecutorConfigs {
    /// Normalise all variant keys in-place
    fn canonicalise(&mut self) {
        for profile in self.executors.values_mut() {
            let mut replacements = Vec::new();
            for key in profile.configurations.keys().cloned().collect::<Vec<_>>() {
                let canon = canonical_variant_key(&key);
                if canon != key {
                    replacements.push((key, canon));
                }
            }
            for (old, new) in replacements {
                if let Some(cfg) = profile.configurations.remove(&old) {
                    profile.configurations.entry(new).or_insert(cfg);
                }
            }
        }
    }

    /// Get cached executor profiles
    pub fn get_cached() -> ExecutorConfigs {
        EXECUTOR_PROFILES_CACHE.read().unwrap().clone()
    }

    /// Load executor profiles from file or defaults
    pub fn load() -> Self {
        let profiles_path = profiles_path();

        let mut defaults = Self::from_defaults();
        defaults.canonicalise();

        let content = match fs::read_to_string(&profiles_path) {
            Ok(content) => content,
            Err(_) => {
                tracing::info!("No user profiles.json found, using defaults only");
                return defaults;
            }
        };

        match serde_json::from_str::<Self>(&content) {
            Ok(mut user_overrides) => {
                tracing::info!("Loaded user profile overrides from profiles.json");
                user_overrides.canonicalise();
                Self::merge_with_defaults(defaults, user_overrides)
            }
            Err(e) => {
                tracing::error!(
                    "Failed to parse user profiles.json: {}, using defaults only",
                    e
                );
                defaults
            }
        }
    }

    /// Deep merge defaults with user overrides
    fn merge_with_defaults(mut defaults: Self, overrides: Self) -> Self {
        for (executor_key, override_profile) in overrides.executors {
            match defaults.executors.get_mut(&executor_key) {
                Some(default_profile) => {
                    for (config_name, config) in override_profile.configurations {
                        default_profile.configurations.insert(config_name, config);
                    }
                }
                None => {
                    defaults.executors.insert(executor_key, override_profile);
                }
            }
        }
        defaults
    }

    /// Load from the embedded defaults
    pub fn from_defaults() -> Self {
        serde_json::from_str(DEFAULT_PROFILES_JSON).unwrap_or_else(|e| {
            tracing::error!("Failed to parse embedded default_profiles.json: {}", e);
            panic!("Default profiles JSON is invalid")
        })
    }

    pub fn get_coding_agent(&self, executor_profile_id: &ExecutorProfileId) -> Option<CodingAgent> {
        self.executors
            .get(&executor_profile_id.executor)
            .and_then(|executor| {
                executor.get_variant(
                    &executor_profile_id
                        .variant
                        .clone()
                        .unwrap_or("DEFAULT".to_string()),
                )
            })
            .cloned()
            .map(|mut agent| {
                executor_profile_id.apply_overrides(&mut agent);
                agent
            })
    }

    pub fn get_coding_agent_or_default(
        &self,
        executor_profile_id: &ExecutorProfileId,
    ) -> CodingAgent {
        self.get_coding_agent(executor_profile_id)
            .unwrap_or_else(|| {
                let mut default_executor_profile_id = executor_profile_id.clone();
                default_executor_profile_id.variant = Some("DEFAULT".to_string());
                self.get_coding_agent(&default_executor_profile_id)
                    .expect("No default variant found")
            })
    }

    /// Whether the agent of `profile` is installed on this machine.
    pub async fn is_available(&self, profile: &ExecutorProfileId) -> bool {
        match self.get_coding_agent(&ExecutorProfileId::new(profile.executor)) {
            Some(agent) => agent.get_availability_info().await.is_available(),
            None => false,
        }
    }

    pub async fn get_recommended_executor_profile(
        &self,
    ) -> Result<ExecutorProfileId, ProfileError> {
        let mut agents_with_info: Vec<(BaseCodingAgent, AvailabilityInfo)> = Vec::new();

        for &base_agent in self.executors.keys() {
            let profile_id = ExecutorProfileId::new(base_agent);
            if let Some(coding_agent) = self.get_coding_agent(&profile_id) {
                let info = coding_agent.get_availability_info().await;
                if info.is_available() {
                    agents_with_info.push((base_agent, info));
                }
            }
        }

        if agents_with_info.is_empty() {
            return Err(ProfileError::NoAvailableExecutorProfile);
        }

        agents_with_info.sort_by(|a, b| match (&a.1, &b.1) {
            (
                AvailabilityInfo::LoginDetected {
                    last_auth_timestamp: time_a,
                },
                AvailabilityInfo::LoginDetected {
                    last_auth_timestamp: time_b,
                },
            ) => time_b.cmp(time_a),
            (AvailabilityInfo::LoginDetected { .. }, AvailabilityInfo::InstallationFound) => {
                std::cmp::Ordering::Less
            }
            (AvailabilityInfo::InstallationFound, AvailabilityInfo::LoginDetected { .. }) => {
                std::cmp::Ordering::Greater
            }
            (AvailabilityInfo::LoginDetected { .. }, AvailabilityInfo::NotFound) => {
                std::cmp::Ordering::Less
            }
            (AvailabilityInfo::NotFound, AvailabilityInfo::LoginDetected { .. }) => {
                std::cmp::Ordering::Greater
            }
            (AvailabilityInfo::InstallationFound, AvailabilityInfo::NotFound) => {
                std::cmp::Ordering::Less
            }
            (AvailabilityInfo::NotFound, AvailabilityInfo::InstallationFound) => {
                std::cmp::Ordering::Greater
            }
            _ => std::cmp::Ordering::Equal,
        });

        let selected = agents_with_info[0].0;
        tracing::info!("Recommended executor: {}", selected);
        Ok(ExecutorProfileId::new(selected))
    }
}

pub fn to_default_variant(id: &ExecutorProfileId) -> ExecutorProfileId {
    ExecutorProfileId {
        variant: None,
        ..id.clone()
    }
}

/// Individual MCP server status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub connected: bool,
}

/// Result of checking MCP servers status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpStatusResult {
    pub ok: bool,
    pub servers: Vec<McpServerStatus>,
    pub error: Option<String>,
    pub message: Option<String>,
}

fn add_parent_dir_to_path_env(command: &mut tokio::process::Command, executable: &Path) {
    let Some(parent) = executable.parent() else {
        return;
    };

    let mut path_entries = vec![parent.to_path_buf()];
    if let Some(existing_path) = std::env::var_os("PATH") {
        path_entries.extend(std::env::split_paths(&existing_path));
    }

    if let Ok(updated_path) = std::env::join_paths(path_entries) {
        command.env("PATH", updated_path);
    }
}

/// Check MCP server status for the requested executor's CLI.
pub async fn check_mcp_status(executor: BaseCodingAgent) -> McpStatusResult {
    match executor {
        BaseCodingAgent::ClaudeCode => check_claude_mcp_status().await,
        BaseCodingAgent::Codex => check_codex_mcp_status().await,
        // pi and Hermes do not expose a chro-managed MCP server list.
        BaseCodingAgent::Pi | BaseCodingAgent::Hermes => McpStatusResult {
            ok: true,
            servers: Vec::new(),
            error: None,
            message: None,
        },
        BaseCodingAgent::Gemini => check_gemini_mcp_status().await,
        BaseCodingAgent::Grok => check_grok_mcp_status().await,
        BaseCodingAgent::Antigravity => check_antigravity_mcp_status().await,
    }
}

/// Resolve a manifest CLI and build a command for it, prepending the binary's
/// directory to `PATH` so co-located runtimes (e.g. a Node shim's `node`) are
/// reachable. Falls back to the bare command name when discovery fails.
async fn mcp_command(
    manifest: &'static crate::cli_manifest::CliManifest,
) -> tokio::process::Command {
    match crate::cli_resolver::resolve_cli(manifest).await {
        Some(resolved) => {
            // Normalize for the host platform so a Windows `.cmd` shim runs
            // through the command interpreter. Subcommand args the caller
            // appends flow through as trailing argv, which is exactly right for
            // `%ComSpec% /d /c <shim> <subcommand...>`.
            let invocation = crate::spawn::prepare_invocation(resolved.path.clone(), Vec::new());
            let mut command = match invocation {
                Ok(invocation) => {
                    let mut command = process::tokio_command(&invocation.program);
                    command.args(&invocation.args);
                    command
                }
                Err(_) => process::tokio_command(&resolved.path),
            };
            // PATH gets the shim's own directory so a co-located `node` runtime
            // resolves; use the original resolved path, not the interpreter.
            add_parent_dir_to_path_env(&mut command, &resolved.path);
            command
        }
        None => process::tokio_command(manifest.command),
    }
}

async fn check_claude_mcp_status() -> McpStatusResult {
    let mut command = mcp_command(&crate::cli_manifest::CLAUDE).await;
    let result = command.args(["mcp", "list"]).output().await;

    match result {
        Ok(output) => {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let servers = parse_mcp_list_output(&stdout);
                McpStatusResult {
                    ok: true,
                    servers,
                    error: None,
                    message: None,
                }
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                McpStatusResult {
                    ok: false,
                    servers: Vec::new(),
                    error: Some("COMMAND_FAILED".to_string()),
                    message: Some(stderr),
                }
            }
        }
        Err(err) => McpStatusResult {
            ok: false,
            servers: Vec::new(),
            error: Some("NOT_FOUND".to_string()),
            message: Some(err.to_string()),
        },
    }
}

/// `gemini mcp list` prints one `<glyph> name: command (transport) - Status`
/// line per server after a header, the same shape as Claude's list.
async fn check_gemini_mcp_status() -> McpStatusResult {
    let mut command = mcp_command(&crate::cli_manifest::GEMINI).await;
    // Bypass the folder-trust gate that would otherwise abort a headless run.
    command.env("GEMINI_CLI_TRUST_WORKSPACE", "true");
    let result = command.args(["mcp", "list"]).output().await;

    match result {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            McpStatusResult {
                ok: true,
                servers: parse_mcp_list_output(&stdout),
                error: None,
                message: None,
            }
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            McpStatusResult {
                ok: false,
                servers: Vec::new(),
                error: Some("COMMAND_FAILED".to_string()),
                message: Some(stderr),
            }
        }
        Err(err) => McpStatusResult {
            ok: false,
            servers: Vec::new(),
            error: Some("NOT_FOUND".to_string()),
            message: Some(err.to_string()),
        },
    }
}

/// `grok mcp doctor` is the CLI's live probe: it starts every configured
/// server (including the ones Grok imports from Claude's config) and reports
/// the handshake per server, which is the same depth `claude mcp list`
/// reports. `grok mcp list` only echoes the configuration.
async fn check_grok_mcp_status() -> McpStatusResult {
    let mut command = mcp_command(&crate::cli_manifest::GROK).await;
    let result = command.args(["mcp", "doctor"]).output().await;

    match result {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            McpStatusResult {
                ok: true,
                servers: parse_grok_mcp_doctor_output(&stdout),
                error: None,
                message: None,
            }
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            McpStatusResult {
                ok: false,
                servers: Vec::new(),
                error: Some("COMMAND_FAILED".to_string()),
                message: Some(stderr),
            }
        }
        Err(err) => McpStatusResult {
            ok: false,
            servers: Vec::new(),
            error: Some("NOT_FOUND".to_string()),
            message: Some(err.to_string()),
        },
    }
}

/// Parse `grok mcp doctor` output. Each server opens a two-space-indented
/// `name (transport: command)` header followed by four-space-indented check
/// lines; a server counts as connected once a `✓ handshake OK` check appears.
/// The leading `Config sources` block has the same indentation but no
/// parenthesised transport, so it never opens a server.
fn parse_grok_mcp_doctor_output(output: &str) -> Vec<McpServerStatus> {
    let mut servers: Vec<McpServerStatus> = Vec::new();
    let mut in_server = false;

    for line in output.lines() {
        let is_check_line = line.starts_with("    ");
        let is_header_line = line.starts_with("  ") && !is_check_line;

        if is_header_line {
            in_server = false;
            let header = line.trim();
            if let Some((name, rest)) = header.split_once(" (")
                && let Some(transport) = rest.strip_suffix(')')
            {
                let command = transport
                    .split_once(": ")
                    .map(|(_, command)| command)
                    .unwrap_or(transport)
                    .trim()
                    .to_string();
                servers.push(McpServerStatus {
                    name: name.trim().to_string(),
                    command,
                    connected: false,
                });
                in_server = true;
            }
            continue;
        }

        if is_check_line
            && in_server
            && line.trim().starts_with('✓')
            && line.contains("handshake OK")
            && let Some(server) = servers.last_mut()
        {
            server.connected = true;
        }
    }

    servers
}

async fn check_codex_mcp_status() -> McpStatusResult {
    let mut command = mcp_command(&crate::cli_manifest::CODEX).await;
    let result = command.args(["mcp", "list", "--json"]).output().await;

    match result {
        Ok(output) => {
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return McpStatusResult {
                    ok: false,
                    servers: Vec::new(),
                    error: Some("COMMAND_FAILED".to_string()),
                    message: Some(stderr),
                };
            }

            match serde_json::from_slice::<Vec<CodexMcpServer>>(&output.stdout) {
                Ok(entries) => {
                    let servers = entries
                        .into_iter()
                        .map(|entry| McpServerStatus {
                            name: entry.name,
                            command: entry.transport.display_command(),
                            connected: entry.enabled,
                        })
                        .collect();
                    McpStatusResult {
                        ok: true,
                        servers,
                        error: None,
                        message: None,
                    }
                }
                Err(err) => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let servers = parse_mcp_list_output(&stdout);
                    McpStatusResult {
                        ok: true,
                        servers,
                        error: None,
                        message: Some(format!("failed to parse Codex JSON: {err}")),
                    }
                }
            }
        }
        Err(err) => McpStatusResult {
            ok: false,
            servers: Vec::new(),
            error: Some("NOT_FOUND".to_string()),
            message: Some(err.to_string()),
        },
    }
}

async fn check_antigravity_mcp_status() -> McpStatusResult {
    let mut command = mcp_command(&crate::cli_manifest::ANTIGRAVITY).await;
    match command.args(["mcp", "list"]).output().await {
        Ok(output) if output.status.success() => McpStatusResult {
            ok: true,
            servers: parse_antigravity_mcp_list(&String::from_utf8_lossy(&output.stdout)),
            error: None,
            message: None,
        },
        Ok(output) => McpStatusResult {
            ok: false,
            servers: Vec::new(),
            error: Some("COMMAND_FAILED".to_string()),
            message: Some(String::from_utf8_lossy(&output.stderr).trim().to_string()),
        },
        Err(err) => McpStatusResult {
            ok: false,
            servers: Vec::new(),
            error: Some("NOT_FOUND".to_string()),
            message: Some(err.to_string()),
        },
    }
}

/// Parse `agy mcp list`: a header row then one row per server,
///
/// ```text
/// NAME   TYPE   STATUS   COMMAND/URL
/// probe  stdio  enabled  npx -y some-server /work
/// ```
///
/// or `No MCP servers configured.` The CLI does not connect to the servers to
/// list them, so "connected" here means enabled.
fn parse_antigravity_mcp_list(output: &str) -> Vec<McpServerStatus> {
    output
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("NAME"))
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let name = columns.next()?.to_string();
            let _kind = columns.next()?;
            let status = columns.next()?;
            Some(McpServerStatus {
                name,
                command: columns.collect::<Vec<_>>().join(" "),
                connected: status == "enabled",
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct CodexMcpServer {
    name: String,
    enabled: bool,
    transport: CodexMcpTransport,
}

#[derive(Debug, Deserialize)]
struct CodexMcpTransport {
    #[serde(rename = "type")]
    kind: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    url: Option<String>,
}

impl CodexMcpTransport {
    fn display_command(&self) -> String {
        match self.kind.as_str() {
            "stdio" => {
                let mut parts = Vec::new();
                if let Some(cmd) = &self.command {
                    parts.push(cmd.clone());
                }
                if let Some(args) = &self.args {
                    parts.extend(args.clone());
                }
                parts.join(" ").trim().to_string()
            }
            "streamable_http" => self
                .url
                .clone()
                .or_else(|| self.command.clone())
                .unwrap_or_default(),
            _ => self
                .command
                .clone()
                .or_else(|| self.url.clone())
                .unwrap_or_default(),
        }
    }
}

/// Parse the output of the Claude or Gemini CLI `mcp list` command.
/// Expected format per line:
/// `server-name: command args - ✓ Connected` or `server-name: command args - ✗ Failed`
/// (Gemini prefixes each line with the status glyph instead and adds a
/// `Configured MCP servers:` header.)
fn parse_mcp_list_output(output: &str) -> Vec<McpServerStatus> {
    let mut servers = Vec::new();

    for line in output.lines() {
        let line = line.trim().trim_start_matches(['✓', '✗']).trim_start();

        if line.is_empty()
            || line.starts_with("Checking")
            || line.starts_with("Configured MCP servers")
            || line.starts_with("No MCP servers")
        {
            continue;
        }

        if let Some(colon_pos) = line.find(':') {
            let name = line[..colon_pos].trim().to_string();
            let rest = line[colon_pos + 1..].trim();

            let (command, connected) = if let Some(dash_pos) = rest.rfind(" - ") {
                let cmd = rest[..dash_pos].trim().to_string();
                let status_part = &rest[dash_pos + 3..];
                let is_connected = status_part.contains('✓') || status_part.contains("Connected");
                (cmd, is_connected)
            } else {
                (rest.to_string(), false)
            };

            servers.push(McpServerStatus {
                name,
                command,
                connected,
            });
        }
    }

    servers
}

/// Installation info for executor CLIs, used to report what is detected.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutorInstallInfo {
    pub installed: bool,
    pub command: String,
    pub resolved_path: Option<String>,
    pub detected_version: Option<String>,
}

/// Aggregated install status for all known executors and tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutorInstallStatusResult {
    pub claude_code: ExecutorInstallInfo,
    pub codex: ExecutorInstallInfo,
    pub pi: ExecutorInstallInfo,
    pub gemini: ExecutorInstallInfo,
    pub grok: ExecutorInstallInfo,
    pub antigravity: ExecutorInstallInfo,
    pub hermes: ExecutorInstallInfo,
    pub git: ExecutorInstallInfo,
}

async fn detect_install_info(
    command: &'static str,
    manifest: Option<&'static CliManifest>,
    refresh: impl std::future::Future<Output = bool>,
) -> ExecutorInstallInfo {
    let resolved_path = match manifest {
        Some(manifest) => crate::cli_resolver::resolve_cli_with_refresh(manifest, refresh)
            .await
            .map(|resolved| resolved.path),
        None => crate::shell::resolve_executable_path_with_refresh(command, refresh).await,
    };
    let detected_version = match resolved_path.as_ref() {
        Some(path) => detect_installed_version(path).await,
        None => None,
    };
    let resolved_path = resolved_path.map(|path| path.to_string_lossy().into_owned());

    ExecutorInstallInfo {
        installed: resolved_path.is_some(),
        command: command.to_string(),
        resolved_path,
        detected_version,
    }
}

async fn detect_installed_version(resolved_path: &Path) -> Option<String> {
    let output = process::tokio_command(resolved_path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .ok()?;

    if !output.status.success() {
        return None;
    }

    extract_detected_version(&output.stdout, &output.stderr)
}

/// The version number in the first non-empty line of `--version` output
/// (stdout, else stderr): `git version 2.43.0` reports `2.43.0`. `None`
/// when that line holds no dotted version number.
fn extract_detected_version(stdout: &[u8], stderr: &[u8]) -> Option<String> {
    let text = [stdout, stderr].into_iter().find_map(|candidate| {
        let text = String::from_utf8_lossy(candidate);
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string)
    })?;
    text.split_whitespace().find_map(version_number)
}

/// `1.2.3`, `v1.2.3`, `1.2.3-beta.1` or `1.2.3+build`: at least two numeric
/// components, then an optional pre-release or build suffix.
fn version_number(word: &str) -> Option<String> {
    let word = word.strip_prefix('v').unwrap_or(word);
    let (core, suffix) = match word.find(['-', '+']) {
        Some(at) => (&word[..at], Some(&word[at + 1..])),
        None => (word, None),
    };
    let numeric = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let core_ok = core.split('.').count() >= 2 && core.split('.').all(numeric);
    let suffix_ok = suffix.is_none_or(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
    });
    (core_ok && suffix_ok).then(|| word.to_string())
}

/// Query install status for all executors.
///
/// This checks whether the CLI command required by the renderer auth flow can
/// actually be resolved from the current environment.
pub async fn get_install_status_all() -> ExecutorInstallStatusResult {
    use crate::cli_manifest::{ANTIGRAVITY, CLAUDE, CODEX, GEMINI, GROK, HERMES, PI};
    detect_install_status_all(
        [
            (CLAUDE.command, Some(&CLAUDE)),
            (CODEX.command, Some(&CODEX)),
            (PI.command, Some(&PI)),
            (GEMINI.command, Some(&GEMINI)),
            (GROK.command, Some(&GROK)),
            (ANTIGRAVITY.command, Some(&ANTIGRAVITY)),
            (HERMES.command, Some(&HERMES)),
            ("git", None),
        ],
        crate::shell::refresh_login_shell_path,
    )
    .await
}

type InstallTarget = (&'static str, Option<&'static CliManifest>);

/// Agents plus Git, in `ExecutorInstallStatusResult` field order.
const INSTALL_TARGETS: usize = 8;

async fn detect_install_status_all<F, Fut>(
    targets: [InstallTarget; INSTALL_TARGETS],
    refresh: F,
) -> ExecutorInstallStatusResult
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    // Lazy and scoped to this pass: every miss awaits the same refresh,
    // including misses that arrive after it finished or left PATH unchanged.
    let refresh = refresh().shared();
    collect_install_status(
        targets.map(|(command, manifest)| detect_install_info(command, manifest, refresh.clone())),
    )
    .await
}

async fn collect_install_status(
    detections: [impl std::future::Future<Output = ExecutorInstallInfo>; INSTALL_TARGETS],
) -> ExecutorInstallStatusResult {
    let results = futures::future::join_all(detections).await;
    let [
        claude_code,
        codex,
        pi,
        gemini,
        grok,
        antigravity,
        hermes,
        git,
    ] = results.try_into().unwrap();
    ExecutorInstallStatusResult {
        claude_code,
        codex,
        pi,
        gemini,
        grok,
        antigravity,
        hermes,
        git,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_antigravity_mcp_list;

    #[test]
    fn without_an_override_a_debug_build_uses_the_source_tree() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dev_assets");
        assert_eq!(super::debug_asset_dir_from(None), source);
        assert_eq!(
            super::debug_asset_dir_from(Some(std::ffi::OsString::new())),
            source
        );
        assert_eq!(
            super::debug_asset_dir_from(Some("/profile".into())),
            std::path::Path::new("/profile")
        );
    }

    /// The only test in this crate that sets `CHRO_ASSET_DIR`.
    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_reads_profiles_json_from_chro_asset_dir() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("profile");
        // SAFETY: test-only env mutation; no other test in this crate reads
        // or writes this key.
        unsafe { std::env::set_var("CHRO_ASSET_DIR", &directory) };
        let resolved = super::profiles_path();
        unsafe { std::env::remove_var("CHRO_ASSET_DIR") };
        assert_eq!(resolved, directory.join("profiles.json"));
    }
    #[test]
    fn antigravity_mcp_list_reads_the_table() {
        let servers = parse_antigravity_mcp_list(
            "NAME   TYPE   STATUS    COMMAND/URL\nprobe  stdio  enabled   npx -y some-server /work\nweb    http   disabled  https://example.com/mcp\n",
        );
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "probe");
        assert_eq!(servers[0].command, "npx -y some-server /work");
        assert!(servers[0].connected);
        assert!(!servers[1].connected);
        assert!(parse_antigravity_mcp_list("No MCP servers configured.\n").is_empty());
    }

    #[test]
    fn model_override_applies_to_antigravity() {
        let profile = ExecutorProfileId {
            model: Some("gemini-4-neon-high".to_string()),
            ..ExecutorProfileId::new(BaseCodingAgent::Antigravity)
        };
        let mut agent = CodingAgent::Antigravity(Default::default());
        profile.apply_overrides(&mut agent);
        let CodingAgent::Antigravity(agy) = agent else {
            panic!("expected Antigravity agent");
        };
        assert_eq!(agy.model.as_deref(), Some("gemini-4-neon-high"));
    }

    use super::{
        ExecutorProfileId, SpeedMode, extract_detected_version, parse_grok_mcp_doctor_output,
        parse_mcp_list_output,
    };
    use crate::executors::{BaseCodingAgent, CodingAgent, codex::ReasoningEffort};

    #[tokio::test]
    async fn onboarding_detection_missing_clis_share_one_refresh_per_pass() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static MISSING: crate::cli_manifest::CliManifest = crate::cli_manifest::CliManifest {
            name: "missing",
            command: "chro-missing-onboarding-test",
            env_override: None,
            home_env: None,
            default_home: None,
            candidates: &[],
            install_hint: "n/a",
        };
        let refreshes = AtomicUsize::new(0);
        // Both a changed and an unchanged/failed PATH result must be reused.
        for changed in [false, true] {
            for pass in 1..=2 {
                let mut targets = [(MISSING.command, Some(&MISSING)); super::INSTALL_TARGETS];
                // Exercise the generic executable resolver used by Git too.
                targets[super::INSTALL_TARGETS - 1].1 = None;
                let result = super::detect_install_status_all(targets, || async {
                    refreshes.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    changed
                })
                .await;
                assert!(!result.claude_code.installed);
                assert!(!result.codex.installed);
                assert!(!result.pi.installed);
                assert!(!result.gemini.installed);
                assert!(!result.grok.installed);
                assert!(!result.antigravity.installed);
                assert!(!result.hermes.installed);
                assert!(!result.git.installed);
                assert_eq!(refreshes.load(Ordering::SeqCst), pass);
            }
            refreshes.store(0, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn onboarding_detection_probes_run_concurrently() {
        use std::{
            sync::atomic::{AtomicUsize, Ordering},
            time::{Duration, Instant},
        };
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let started = Instant::now();
        let detections = [
            "claude", "codex", "pi", "gemini", "grok", "agy", "hermes", "git",
        ]
        .map(|command| {
            let active = &active;
            let peak = &peak;
            async move {
                let in_flight = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(in_flight, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(100)).await;
                active.fetch_sub(1, Ordering::SeqCst);
                super::ExecutorInstallInfo {
                    installed: false,
                    command: command.into(),
                    resolved_path: None,
                    detected_version: None,
                }
            }
        });
        let result = super::collect_install_status(detections).await;
        let elapsed = started.elapsed();
        assert_eq!(
            peak.load(Ordering::SeqCst),
            super::INSTALL_TARGETS,
            "all probes must overlap"
        );
        assert!(
            elapsed < Duration::from_millis(400),
            "eight 100ms probes took {elapsed:?}"
        );
        assert_eq!(result.claude_code.command, "claude");
        assert_eq!(result.codex.command, "codex");
        assert_eq!(result.pi.command, "pi");
        assert_eq!(result.gemini.command, "gemini");
        assert_eq!(result.grok.command, "grok");
        assert_eq!(result.antigravity.command, "agy");
        assert_eq!(result.hermes.command, "hermes");
        assert_eq!(result.git.command, "git");
    }

    #[tokio::test]
    #[ignore = "measures the real CLIs installed on this machine"]
    async fn onboarding_detection_wall_time() {
        let started = std::time::Instant::now();
        let status = super::get_install_status_all().await;
        println!("get_install_status_all wall time: {:?}", started.elapsed());
        for info in [
            status.claude_code,
            status.codex,
            status.pi,
            status.gemini,
            status.grok,
            status.git,
        ] {
            println!(
                "{}: installed={}, version={:?}",
                info.command, info.installed, info.detected_version
            );
        }
    }

    #[test]
    fn model_and_effort_overrides_apply_to_grok() {
        let profile = ExecutorProfileId {
            model: Some("grok-4.6".to_string()),
            reasoning_effort: Some(ReasoningEffort::High),
            ..ExecutorProfileId::new(BaseCodingAgent::Grok)
        };
        let mut agent = CodingAgent::Grok(Default::default());
        profile.apply_overrides(&mut agent);
        match agent {
            CodingAgent::Grok(grok) => {
                assert_eq!(grok.model.as_deref(), Some("grok-4.6"));
                assert_eq!(grok.reasoning_effort, Some(ReasoningEffort::High));
            }
            _ => panic!("expected Grok agent"),
        }
    }

    #[test]
    fn model_override_applies_to_gemini() {
        let profile = ExecutorProfileId {
            model: Some("flash".to_string()),
            ..ExecutorProfileId::new(BaseCodingAgent::Gemini)
        };
        let mut agent = CodingAgent::Gemini(Default::default());
        profile.apply_overrides(&mut agent);
        match agent {
            CodingAgent::Gemini(gemini) => assert_eq!(gemini.model.as_deref(), Some("flash")),
            _ => panic!("expected Gemini agent"),
        }
    }

    #[test]
    fn gemini_mcp_list_lines_parse_like_claude_with_status_glyphs() {
        let output = "Configured MCP servers:\n\n✗ echo-probe: cat  (stdio) - Disconnected\n✓ remote: http://h/mcp (http) - Connected\n";
        let servers = parse_mcp_list_output(output);
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "echo-probe");
        assert_eq!(servers[0].command, "cat  (stdio)");
        assert!(!servers[0].connected);
        assert_eq!(servers[1].name, "remote");
        assert!(servers[1].connected);
        assert!(parse_mcp_list_output("No MCP servers configured.\n").is_empty());
    }

    #[test]
    fn grok_mcp_doctor_output_parses_servers_and_handshakes() {
        // Captured from grok 1.0.5 (`grok mcp doctor`).
        let output = "\nMCP Doctor\n\n  Config sources\n    ~/.grok/config.toml                      1 servers\n    ~/.claude.json                           2 servers\n    .mcp.json                                not found\n\n  open-pencil (stdio: openpencil-mcp)\n    ✓ command found (/usr/local/bin/openpencil-mcp)\n    ✓ server started (0.0s)\n    ✗ handshake failed (connection closed: initialize response)\n    → check server logs\n\n  playwright-mcp (stdio: npx @playwright/mcp@latest)\n    ✓ command found (/usr/local/bin/npx)\n    ✓ server started (0.0s)\n    ✓ handshake OK (protocol 2025-11-25)\n    ✓ 24 tools discovered\n\n  freee (http: https://mcp.example.test/mcp)\n    ✓ server started (0.2s)\n    ✗ handshake failed (Auth required)\n";
        let servers = parse_grok_mcp_doctor_output(output);
        let summary: Vec<(&str, &str, bool)> = servers
            .iter()
            .map(|s| (s.name.as_str(), s.command.as_str(), s.connected))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("open-pencil", "openpencil-mcp", false),
                ("playwright-mcp", "npx @playwright/mcp@latest", true),
                ("freee", "https://mcp.example.test/mcp", false),
            ]
        );
        assert!(
            parse_grok_mcp_doctor_output(
                "\nMCP Doctor\n\n  Config sources\n    ~/.grok/config.toml 0 servers\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn reasoning_effort_override_applies_to_claude_code() {
        let profile = ExecutorProfileId {
            reasoning_effort: Some(ReasoningEffort::Max),
            ..ExecutorProfileId::new(BaseCodingAgent::ClaudeCode)
        };
        let mut agent = CodingAgent::ClaudeCode(Default::default());
        profile.apply_overrides(&mut agent);
        match agent {
            CodingAgent::ClaudeCode(claude) => {
                assert_eq!(claude.effort, Some(ReasoningEffort::Max));
            }
            _ => panic!("expected Claude Code agent"),
        }
    }

    #[test]
    fn speed_override_applies_to_claude_code() {
        let profile = ExecutorProfileId {
            speed: Some(SpeedMode::Fast),
            ..ExecutorProfileId::new(BaseCodingAgent::ClaudeCode)
        };
        let mut agent = CodingAgent::ClaudeCode(Default::default());
        profile.apply_overrides(&mut agent);
        match agent {
            CodingAgent::ClaudeCode(claude) => {
                assert_eq!(claude.speed, Some(SpeedMode::Fast));
            }
            _ => panic!("expected Claude Code agent"),
        }
    }

    #[test]
    fn extract_detected_version_prefers_stdout() {
        let version = extract_detected_version(b"claude 1.0.72\n", b"warning 9.9.9");

        assert_eq!(version.as_deref(), Some("1.0.72"));
    }

    #[test]
    fn extract_detected_version_falls_back_to_stderr() {
        let version = extract_detected_version(b"", b"codex 0.1.0\n");

        assert_eq!(version.as_deref(), Some("0.1.0"));
    }

    /// The UI renders `v{version}`, so only the version number is reported,
    /// never the CLI's own wording around it.
    #[test]
    fn extract_detected_version_keeps_only_the_version_number() {
        for (output, expected) in [
            ("git version 2.43.0", "2.43.0"),
            ("git version 2.39.5 (Apple Git-154)", "2.39.5"),
            ("codex-cli 0.162.1", "0.162.1"),
            ("2.0.14 (Claude Code)", "2.0.14"),
            ("v0.8.3", "0.8.3"),
            ("pi 1.2.0-beta.3", "1.2.0-beta.3"),
            ("tool 1.4.0+build.7", "1.4.0+build.7"),
        ] {
            assert_eq!(
                extract_detected_version(output.as_bytes(), b"").as_deref(),
                Some(expected),
                "{output}"
            );
        }
    }

    #[test]
    fn extract_detected_version_without_a_version_number_is_none() {
        assert_eq!(
            extract_detected_version(b"usage: tool [options]\n", b""),
            None
        );
        assert_eq!(extract_detected_version(b"\n  \n", b""), None);
    }
}
