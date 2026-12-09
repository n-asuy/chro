//! Per-project configuration loaded from a project root, with a status so the
//! UI can show whether config was found, defaulted, or failed to parse.

use serde::{Deserialize, Serialize};

/// Project-local config file name, looked for at the project root.
pub const PROJECT_CONFIG_FILE: &str = ".chro.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectConfig {
    /// Default base branch agents fork from.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// Setup commands run when a worktree is created.
    #[serde(default)]
    pub setup_commands: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectConfigStatus {
    Loaded,
    Defaulted,
    ParseError(String),
}

/// Reading the file needs a real filesystem; portable hosts receive the
/// resolved config from the backend instead.
#[cfg(feature = "native")]
impl ProjectConfig {
    /// Load `<root>/.chro.json`, reporting how it was resolved.
    pub fn load_with_status(root: &std::path::Path) -> (ProjectConfig, ProjectConfigStatus) {
        let path = root.join(PROJECT_CONFIG_FILE);
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(config) => (config, ProjectConfigStatus::Loaded),
                Err(err) => (
                    ProjectConfig::default(),
                    ProjectConfigStatus::ParseError(err.to_string()),
                ),
            },
            Err(_) => (ProjectConfig::default(), ProjectConfigStatus::Defaulted),
        }
    }
}
