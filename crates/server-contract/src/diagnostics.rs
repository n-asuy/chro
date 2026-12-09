use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeInfoResponse {
    pub base_dir: String,
    pub entries: Vec<WorktreeEntryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeEntryInfo {
    pub path: String,
    pub name: String,
    pub modified_at: Option<String>,
    /// Name of the project whose task created the directory, when the directory
    /// can still be traced back to a task record.
    #[serde(default)]
    pub project: Option<String>,
    /// Whether a task still claims the directory. Older servers omit the field,
    /// which decodes as [`WorktreeActivity::Unknown`].
    #[serde(default)]
    pub activity: WorktreeActivity,
}

/// Whether the task that owns a worktree directory is still open.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeActivity {
    /// A pending or in-progress task still points at the directory.
    Active,
    /// Every task that pointed at the directory has completed, failed, or been
    /// cancelled.
    Finished,
    /// No task record references the directory.
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeSizesResponse {
    pub sizes: HashMap<String, u64>,
    pub total_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CleanupWorktreesRequest {
    pub paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CleanupWorktreesResponse {
    pub deleted_count: usize,
    pub deleted_paths: Vec<String>,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FlagStatus {
    Experimental,
    RollingOut,
    Graduated,
    Killed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FlagRollout {
    Local,
    Remote,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FlagView {
    pub key: String,
    /// Effective server value. Clients may only opt out of an offered beta.
    #[serde(alias = "resolved_value")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FlagRegistryResponse {
    pub flags: Vec<FlagView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CliStatus {
    pub name: String,
    pub found: bool,
    pub path: Option<String>,
    pub source: Option<String>,
    pub version: Option<String>,
    pub install_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CliStatusResponse {
    pub agents: Vec<CliStatus>,
    pub server_version: String,
    pub latest_release: Option<String>,
    pub update_available: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_entries_from_an_older_server_decode_as_unowned() {
        let response: WorktreeInfoResponse = serde_json::from_value(serde_json::json!({
            "base_dir": "/tmp/worktrees",
            "entries": [{
                "path": "/tmp/worktrees/ch/abcd-task",
                "name": "ch/abcd-task",
                "modified_at": null
            }]
        }))
        .unwrap();
        assert_eq!(response.entries[0].project, None);
        assert_eq!(response.entries[0].activity, WorktreeActivity::Unknown);
    }

    #[test]
    fn worktree_entries_carry_the_owning_project_and_activity() {
        let response: WorktreeInfoResponse = serde_json::from_value(serde_json::json!({
            "base_dir": "/tmp/worktrees",
            "entries": [{
                "path": "/tmp/worktrees/ch/abcd-task",
                "name": "ch/abcd-task",
                "modified_at": "2026-09-11T04:25:45Z",
                "project": "chro-gpui",
                "activity": "finished"
            }]
        }))
        .unwrap();
        assert_eq!(response.entries[0].project.as_deref(), Some("chro-gpui"));
        assert_eq!(response.entries[0].activity, WorktreeActivity::Finished);
    }

    #[test]
    fn flag_registry_only_exposes_public_beta_state() {
        let response: FlagRegistryResponse = serde_json::from_value(serde_json::json!({
            "flags": [{
                "key": "session_references_popover",
                "enabled": true
            }]
        }))
        .unwrap();
        assert!(response.flags[0].enabled);
    }
}

/// Release source shared by the desktop updater and diagnostics.
pub const DEFAULT_UPDATE_REPOSITORY: &str = "n-asuy/chro";

pub fn releases_url() -> String {
    format!("https://github.com/{DEFAULT_UPDATE_REPOSITORY}/releases")
}

#[cfg(test)]
mod agent_status_tests {
    use super::*;
    #[test]
    fn old_cli_payloads_are_read_without_reemitting_path_probe() {
        let status: CliStatusResponse = serde_json::from_value(serde_json::json!({
            "agents": [], "server_version": "1", "latest_release": null,
            "update_available": false, "chro_cli": {"found": true}
        }))
        .unwrap();
        assert!(serde_json::to_value(status)
            .unwrap()
            .get("chro_cli")
            .is_none());
    }
}
