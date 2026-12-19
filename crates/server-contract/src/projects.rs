use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{Project, ProjectId};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectRecord {
    pub id: ProjectId,
    pub slug: Option<String>,
    pub name: String,
    pub git_repo_path: String,
    pub setup_script: Option<String>,
    pub dev_script: Option<String>,
    pub cleanup_script: Option<String>,
    pub copy_files: Option<String>,
    #[serde(default)]
    pub badge_color: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectEnvelope {
    pub project: ProjectRecord,
    pub is_general: bool,
    /// See [`Project::is_current_general`].
    #[serde(default)]
    pub is_current_general: bool,
}

impl From<ProjectEnvelope> for Project {
    fn from(envelope: ProjectEnvelope) -> Self {
        let record = envelope.project;
        Self {
            id: record.id,
            slug: record.slug,
            name: record.name,
            git_repo_path: record.git_repo_path,
            setup_script: record.setup_script,
            dev_script: record.dev_script,
            cleanup_script: record.cleanup_script,
            copy_files: record.copy_files,
            badge_color: record.badge_color,
            created_at: record.created_at,
            updated_at: record.updated_at,
            is_general: envelope.is_general,
            is_current_general: envelope.is_current_general,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnsureProjectRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub git_repo_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetProjectBadgeColorRequest {
    pub badge_color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ProjectEntriesQuery {
    pub relative_path: Option<String>,
    #[serde(default)]
    pub recursive: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFileQuery {
    pub relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    #[serde(rename = "type")]
    pub entry_type: String,
    pub name: String,
    pub display_name: String,
    pub relative_path: String,
    pub extension: Option<String>,
    pub has_children: Option<bool>,
    pub size: Option<u64>,
    pub modified_at: Option<String>,
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<ProjectEntry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectEntriesEnvelope {
    pub entries: Vec<ProjectEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFile {
    pub relative_path: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub modified_at: Option<String>,
    /// Opaque content revision used for optimistic writes. Older servers may
    /// omit it, so clients must treat `None` as lacking CAS support.
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFileEnvelope {
    pub file: ProjectFile,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct MediaQuery {
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub relative_path: String,
    pub kind: String,
    pub size: Option<u64>,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaEnvelope {
    pub items: Vec<MediaItem>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct AssetQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_bridge: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub editor_shell: bool,
    #[serde(default)]
    pub link_bridge: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WriteBinaryFileResponse {
    pub relative_path: String,
    pub size: u64,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteBinaryFileMultipart {
    pub relative_path: String,
    pub file: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryBody {
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoContent;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WriteProjectFileRequest {
    pub relative_path: String,
    pub content: String,
    /// Write only when the current file still has this content revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteProjectFileResponse {
    pub deleted_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateDirectoryRequest {
    pub relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateDirectoryResponse {
    pub entry: ProjectEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenameEntryRequest {
    pub old_relative_path: String,
    pub new_relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenameEntryResponse {
    pub new_relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CopyEntryRequest {
    pub source_relative_path: String,
    pub dest_relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CopyEntryResponse {
    pub entry: ProjectEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectSearchQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_only: Option<bool>,
    pub q: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub case: Option<String>,
    #[serde(default)]
    pub sort: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectLineMatch {
    pub line_number: u64,
    pub line_content: String,
    pub ranges: Vec<[u32; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectSearchResult {
    pub path: String,
    pub is_file: bool,
    pub match_type: String,
    pub line_matches: Vec<ProjectLineMatch>,
    pub modified_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectSearchResponse {
    pub results: Vec<ProjectSearchResult>,
    pub total_files: usize,
    pub total_line_matches: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RevealInFinderRequest {
    pub relative_path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursive_project_entry_uses_the_original_camel_case_shape() {
        let value = serde_json::json!({
            "type": "directory",
            "name": "src",
            "displayName": "src",
            "relativePath": "src",
            "extension": null,
            "hasChildren": true,
            "size": null,
            "modifiedAt": null,
            "createdAt": null,
            "children": []
        });
        let entry: ProjectEntry = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(entry.entry_type, "directory");
        assert_eq!(serde_json::to_value(entry).unwrap(), value);
    }
}

#[cfg(test)]
mod search_query_tests {
    #[test]
    fn files_only_is_optional_and_survives_query_serialization() {
        let old: super::ProjectSearchQuery =
            serde_json::from_value(serde_json::json!({"q": ""})).unwrap();
        assert_eq!(old.files_only, None);
        let query: super::ProjectSearchQuery =
            serde_json::from_value(serde_json::json!({"q": "", "files_only": true, "limit": 5}))
                .unwrap();
        assert_eq!(serde_json::to_value(query).unwrap()["files_only"], true);
    }
}

/// Name-index resolution shared by project and run file surfaces.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ResolveFileResponse {
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub relative_path: Option<String>,
}

impl AssetQuery {
    pub fn wants_preview_bridge(&self) -> bool {
        matches!(self.preview_bridge.as_deref(), Some("1") | Some("true"))
    }
}
