//! Filesystem API routes for directory browsing.

use axum::{
    extract::{Path, Query, State, WebSocketUpgrade},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use filesystem::{
    FilesystemError, FilesystemService, WorkspaceEntry, WorkspaceEntryDetail, WorkspaceEntryType,
    WorkspaceFile,
};
use local_runtime::ProjectFileService;
pub(crate) use server_contract::{
    CurrentDirectoryResponse, ListDirectoryQuery, WorkspaceEntriesEnvelope, WorkspaceEntriesQuery,
    WorkspaceEntryResponse, WorkspaceFileEnvelope, WorkspaceFileQuery, WorkspaceFileResponse,
};
use server_contract::{DirectoryListResponse, WorkspaceRootQuery, WriteWorkspaceFileRequest};

use std::path::PathBuf;

use super::asset_response::{read_asset, AssetQuery};
use super::path_resolve::{
    read_binary_resolving, read_text_resolving, require_internal, stream_binary_response,
};
use super::workspace::handle_file_events_ws;
use crate::asset_roots::AssetRoot;
use crate::{format_system_time, ApiError, AppState};

async fn list_directory(
    Query(query): Query<ListDirectoryQuery>,
) -> Result<Json<DirectoryListResponse>, ApiError> {
    let fs_service = FilesystemService::new();
    let response = fs_service.list_directory(query.path)?;
    Ok(Json(super::wire::response(response)?))
}

async fn current_directory() -> Result<Json<CurrentDirectoryResponse>, ApiError> {
    let cwd = std::env::current_dir().map_err(FilesystemError::Io)?;
    Ok(Json(CurrentDirectoryResponse {
        path: cwd.to_string_lossy().to_string(),
    }))
}

fn workspace_entry(entry: WorkspaceEntry) -> WorkspaceEntryResponse {
    WorkspaceEntryResponse {
        r#type: match entry.entry_type {
            WorkspaceEntryType::Directory => "directory".into(),
            WorkspaceEntryType::File => "file".into(),
        },
        name: entry.name,
        display_name: entry.display_name,
        relative_path: entry.relative_path,
        extension: entry.extension,
        has_children: entry.has_children,
        size: entry.size,
        modified_at: format_system_time(entry.modified),
        created_at: format_system_time(entry.created),
        children: entry
            .children
            .map(|c| c.into_iter().map(workspace_entry).collect()),
    }
}

fn workspace_file(file: WorkspaceFile) -> WorkspaceFileResponse {
    let revision = file.revision();
    WorkspaceFileResponse {
        revision,
        relative_path: file.relative_path,
        content: file.content,
        size: file.size,
        truncated: file.truncated,
        modified_at: format_system_time(file.modified),
    }
}

fn resolve_workspace_root(abs_path: &str) -> Result<PathBuf, ApiError> {
    let trimmed = abs_path.trim();
    if trimmed.is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'abs_path' is required".into(),
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(ApiError::BadRequest(
            "query parameter 'abs_path' must be an absolute path".into(),
        ));
    }
    let metadata = std::fs::metadata(&path)
        .map_err(|_| ApiError::BadRequest("'abs_path' does not exist".into()))?;
    if !metadata.is_dir() {
        return Err(ApiError::BadRequest(
            "'abs_path' must point to a directory".into(),
        ));
    }
    Ok(path)
}

/// List entries of any absolute filesystem path. Mirrors the project-scoped
/// `/projects/{id}/entries` endpoint but takes an explicit absolute path so
/// that ad-hoc workspace folders ("worktrees") can be browsed independently
/// of the bound project. The path must exist and be a directory.
async fn list_workspace_entries(
    State(state): State<AppState>,
    Query(query): Query<WorkspaceEntriesQuery>,
) -> Result<Json<WorkspaceEntriesEnvelope>, ApiError> {
    let abs_path = resolve_workspace_root(&query.abs_path)?;

    let detail = match query.detail.as_deref() {
        None => WorkspaceEntryDetail::Full,
        Some("basic") => WorkspaceEntryDetail::Basic,
        Some("full") => WorkspaceEntryDetail::Full,
        Some(_) => {
            return Err(ApiError::BadRequest(
                "query parameter 'detail' must be 'basic' or 'full'".into(),
            ));
        }
    };

    let service = ProjectFileService::new(state.runtime(), abs_path);
    let entries = if query.recursive {
        service
            .list_entries_recursive(query.relative_path.as_deref(), detail)
            .await?
    } else {
        service
            .list_entries(query.relative_path.as_deref(), detail)
            .await?
    };

    Ok(Json(WorkspaceEntriesEnvelope {
        entries: entries.into_iter().map(workspace_entry).collect(),
    }))
}

/// Read a text file from any absolute workspace root.
async fn read_workspace_file(
    State(state): State<AppState>,
    Query(query): Query<WorkspaceFileQuery>,
) -> Result<Json<WorkspaceFileEnvelope>, ApiError> {
    if query.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'relative_path' is required".into(),
        ));
    }
    let abs_path = resolve_workspace_root(&query.abs_path)?;
    let root_str = abs_path.to_string_lossy().to_string();
    let service = ProjectFileService::new(state.runtime(), abs_path);
    let file = read_text_resolving(&service, &query.relative_path, &[root_str.as_str()]).await?;

    Ok(Json(WorkspaceFileEnvelope {
        file: workspace_file(file),
    }))
}

/// Write a text file under an absolute workspace root.
async fn write_workspace_file(
    State(state): State<AppState>,
    Json(payload): Json<WriteWorkspaceFileRequest>,
) -> Result<Json<WorkspaceFileEnvelope>, ApiError> {
    if payload.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest("relative_path is required".into()));
    }
    let abs_path = resolve_workspace_root(&payload.abs_path)?;
    let root_str = abs_path.to_string_lossy().to_string();
    let resolved = require_internal(&payload.relative_path, &root_str)?;
    let service = ProjectFileService::new(state.runtime(), abs_path);
    let file = service
        .write_file_with_revision(
            &resolved,
            &payload.content,
            payload.expected_revision.as_deref(),
        )
        .await?;

    Ok(Json(WorkspaceFileEnvelope {
        file: workspace_file(file),
    }))
}

/// WebSocket stream of file change events under an absolute workspace root.
async fn stream_workspace_file_events(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Query(query): Query<WorkspaceRootQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let abs_path = resolve_workspace_root(&query.abs_path)?;
    let events = state.runtime().subscribe_workspace_file_events(abs_path);
    Ok(ws.on_upgrade(move |socket| async move {
        let _client = state.backend.connected();
        handle_file_events_ws(socket, events).await
    }))
}

/// Read a binary file from any absolute workspace root.
async fn read_workspace_binary_file(
    State(state): State<AppState>,
    Query(query): Query<WorkspaceFileQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if query.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'relative_path' is required".into(),
        ));
    }
    let abs_path = resolve_workspace_root(&query.abs_path)?;
    let root_str = abs_path.to_string_lossy().to_string();
    let service = ProjectFileService::new(state.runtime(), abs_path);
    let binary_file =
        read_binary_resolving(&service, &query.relative_path, &[root_str.as_str()]).await?;

    stream_binary_response(binary_file, "private, max-age=3600", &headers).await
}

/// Path-based asset endpoint for HTML preview from arbitrary workspace roots.
/// The workspace root absolute path is base64url-encoded as a single path
/// segment so that relative URLs in served HTML resolve to sibling assets.
async fn read_workspace_asset(
    State(state): State<AppState>,
    Path((encoded_root, relative_path)): Path<(String, String)>,
    Query(asset_query): Query<AssetQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    read_asset(
        &state,
        &AssetRoot::Workspace(encoded_root),
        &relative_path,
        &asset_query,
        &headers,
    )
    .await
}

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/filesystem/directory", get(list_directory))
        .route("/filesystem/cwd", get(current_directory))
        .route("/filesystem/workspace-entries", get(list_workspace_entries))
        .route(
            "/filesystem/workspace-file",
            get(read_workspace_file).put(write_workspace_file),
        )
        .route(
            "/filesystem/workspace-file-events",
            get(stream_workspace_file_events),
        )
        .route(
            "/filesystem/workspace-binary-file",
            get(read_workspace_binary_file),
        )
        .route(
            "/filesystem/workspace-asset/:encoded_root/*relative_path",
            get(read_workspace_asset),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_reads_include_a_stable_content_revision() {
        let response = workspace_file(WorkspaceFile {
            relative_path: "note.md".into(),
            content: "before".into(),
            size: 6,
            modified: None,
            truncated: false,
        });
        assert_eq!(
            response.revision.as_deref(),
            Some(super::super::projects::content_revision("before").as_str())
        );
        assert_ne!(
            response.revision.as_deref(),
            Some(super::super::projects::content_revision("after").as_str())
        );
    }

    #[test]
    fn previews_do_not_claim_to_be_revisions_of_the_complete_document() {
        let response = workspace_file(WorkspaceFile {
            relative_path: "large.md".into(),
            content: "preview".into(),
            size: 10_000_000,
            modified: None,
            truncated: true,
        });
        assert!(response.revision.is_none());
    }

    #[test]
    fn workspace_write_requests_remain_compatible_and_retain_revision_guards() {
        let legacy: WriteWorkspaceFileRequest = serde_json::from_value(serde_json::json!({
            "abs_path": "/tmp/extra", "relative_path": "note.md", "content": "text"
        }))
        .unwrap();
        assert!(legacy.expected_revision.is_none());
        let guarded: WriteWorkspaceFileRequest = serde_json::from_value(serde_json::json!({
            "abs_path": "/tmp/extra", "relative_path": "note.md", "content": "text", "expected_revision": "sha256:before"
        })).unwrap();
        assert_eq!(guarded.expected_revision.as_deref(), Some("sha256:before"));
    }
}
