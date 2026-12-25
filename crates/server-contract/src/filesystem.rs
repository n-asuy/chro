use serde::{Deserialize, Serialize};

use crate::{AssetQuery, BinaryBody};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListDirectoryQuery {
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CurrentDirectoryResponse {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
    pub is_git_repo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryListResponse {
    pub entries: Vec<DirectoryEntry>,
    pub current_path: String,
    pub is_git_repo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceEntriesQuery {
    pub abs_path: String,
    pub relative_path: Option<String>,
    #[serde(default)]
    pub recursive: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceFileQuery {
    pub abs_path: String,
    pub relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceAssetRequest {
    pub encoded_root: String,
    pub relative_path: String,
    pub query: AssetQuery,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceEntriesEnvelope {
    pub entries: Vec<WorkspaceEntryResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceFileEnvelope {
    pub file: WorkspaceFileResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEntryResponse {
    pub r#type: String,
    pub name: String,
    pub display_name: String,
    pub relative_path: String,
    pub extension: Option<String>,
    pub has_children: Option<bool>,
    pub size: Option<u64>,
    pub modified_at: Option<String>,
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<WorkspaceEntryResponse>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceFileResponse {
    #[serde(default)]
    pub revision: Option<String>,
    pub relative_path: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceBinaryFileResponse(pub BinaryBody);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAssetResponse(pub BinaryBody);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathProbeRequest {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathProbeBatchResponse {
    /// Opaque primary root and the name revision consulted by this batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_index: Option<(u64, u64)>,
    pub results: Vec<PathProbe>,
}

/// Current name revisions keyed by server-local root identifiers.
pub type NameIndexVersions = std::collections::HashMap<u64, u64>;

/// Result of checking a path-like conversation reference against a project or
/// task-run scope. Missing references intentionally carry no target fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathProbe {
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub absolute_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_file_revision_is_optional_for_older_servers() {
        let legacy: WorkspaceFileEnvelope = serde_json::from_value(serde_json::json!({"file": {
            "relative_path": "note.md", "content": "text", "size": 4, "truncated": false, "modified_at": null
        }})).unwrap();
        assert_eq!(legacy.file.revision, None);
    }

    #[test]
    fn recursive_entries_use_original_camel_case_keys() {
        let value = serde_json::to_value(WorkspaceEntryResponse {
            r#type: "directory".into(),
            name: "src".into(),
            display_name: "src".into(),
            relative_path: "src".into(),
            extension: None,
            has_children: Some(true),
            size: None,
            modified_at: None,
            created_at: None,
            children: Some(Vec::new()),
        })
        .unwrap();
        assert_eq!(value["relativePath"], "src");
        assert_eq!(value["hasChildren"], true);
        assert!(value.get("children").is_some());
    }
}
