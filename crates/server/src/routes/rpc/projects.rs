//! Project management endpoints.

use axum::{
    extract::{Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use db::models::{normalize_badge_color, ProjectRecord};
use filesystem::{
    MediaEntry, WorkspaceEntry, WorkspaceEntryDetail, WorkspaceEntryType, WorkspaceFile,
};
use local_runtime::ProjectFileService;
use server_contract::ResolveFileQuery;
pub(crate) use server_contract::{
    CopyEntryRequest, CopyEntryResponse, CreateDirectoryRequest, CreateDirectoryResponse,
    DeleteProjectFileResponse, EnsureProjectRequest, MediaEnvelope, MediaItem as MediaItemResponse,
    MediaQuery, Project as ProjectListItem, ProjectEntriesEnvelope, ProjectEntriesQuery,
    ProjectEntry as ProjectEntryResponse, ProjectEnvelope, ProjectFile as ProjectFileResponse,
    ProjectFileEnvelope, ProjectFileQuery, ProjectLineMatch, ProjectSearchQuery,
    ProjectSearchResponse, ProjectSearchResult, ProjectsEnvelope, RenameEntryRequest,
    RenameEntryResponse, ResolveFileResponse, RevealInFinderRequest,
    SetProjectBadgeColorRequest as SetBadgeColorRequest, WriteBinaryFileResponse,
    WriteProjectFileRequest,
};

use sha2::{Digest as _, Sha256};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::asset_response::{read_asset, stream_scoped_binary, AssetQuery};
use super::path_resolve::{read_binary_resolving, read_text_resolving, require_internal};
use crate::asset_roots::AssetRoot;
use crate::{format_system_time, ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .merge(issues::router(issues::Sources::default()))
        .route("/projects", get(list_projects))
        .route("/projects/ensure", post(ensure_project))
        .route("/projects/general", post(ensure_general_project))
        .route("/projects/:project_id", get(get_project))
        .route("/projects/:project_id/entries", get(list_project_entries))
        .route("/projects/:project_id/media", get(list_project_media))
        .route(
            "/projects/:project_id/file",
            get(read_project_file)
                .put(write_project_file)
                .delete(delete_project_file),
        )
        .route(
            "/projects/:project_id/binary-file",
            get(read_project_binary_file).post(write_project_binary_file),
        )
        .route(
            "/projects/:project_id/asset/*relative_path",
            get(read_project_asset),
        )
        .route(
            "/projects/:project_id/directory",
            post(create_project_directory),
        )
        .route("/projects/:project_id/rename", post(rename_project_entry))
        .route("/projects/:project_id/copy", post(copy_project_entry))
        .route("/projects/:project_id/search", get(search_project_files))
        .route(
            "/projects/:project_id/resolve-file",
            get(resolve_project_file),
        )
        .route(
            "/projects/:project_id/probe-paths",
            post(probe_project_paths),
        )
        .route(
            "/projects/:project_id/reveal-in-finder",
            post(reveal_in_finder),
        )
        .route(
            "/projects/:project_id/badge-color",
            post(set_project_badge_color),
        )
}

/// Set or clear a project's identity color. The value is normalized to
/// `#rrggbb`; invalid input is rejected rather than silently dropped.
async fn set_project_badge_color(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
    Json(payload): Json<SetBadgeColorRequest>,
) -> Result<Json<ProjectEnvelope>, ApiError> {
    let project = ProjectRecord::get_by_identifier(state.pool(), &identifier)
        .await
        .map_err(|error| match error {
            sqlx::Error::RowNotFound => ApiError::NotFound,
            other => ApiError::Sqlx(other),
        })?;

    let normalized = match payload.badge_color.as_deref() {
        None => None,
        Some(raw) => Some(
            normalize_badge_color(raw)
                .ok_or_else(|| ApiError::BadRequest(format!("invalid badge color: {raw:?}")))?,
        ),
    };

    let updated = state
        .runtime()
        .set_project_badge_color(project.id, normalized.as_deref())
        .await?;
    Ok(Json(resolve_project_envelope(&state, updated).await?))
}

/// Which projects hold general-purpose chats: the persisted registry, plus
/// this server's chats root, which names the one new chats go to.
struct GeneralProjects {
    ids: std::collections::HashSet<Uuid>,
    chats_root: String,
}

impl GeneralProjects {
    async fn load(state: &AppState) -> Result<Self, ApiError> {
        Ok(Self {
            ids: ProjectRecord::general_project_ids(state.pool()).await?,
            chats_root: state.runtime.chats_root().to_string_lossy().into_owned(),
        })
    }

    fn envelope(&self, project: ProjectRecord) -> Result<ProjectEnvelope, ApiError> {
        let is_general = self.ids.contains(&project.id);
        Ok(ProjectEnvelope {
            is_general,
            is_current_general: is_general && project.git_repo_path == self.chats_root,
            project: super::wire::response(project)?,
        })
    }
}

/// Wrap a project, resolving its General flags.
async fn resolve_project_envelope(
    state: &AppState,
    project: ProjectRecord,
) -> Result<ProjectEnvelope, ApiError> {
    GeneralProjects::load(state).await?.envelope(project)
}

/// Wrap one project as a list item, resolving its General flags.
pub(super) async fn resolve_project_list_item(
    state: &AppState,
    project: ProjectRecord,
) -> Result<ProjectListItem, ApiError> {
    Ok(resolve_project_envelope(state, project).await?.into())
}

/// List every known project. Used by the cross-project inbox to resolve task
/// `project_id`s to names without each project being open in the sidebar.
async fn list_projects(State(state): State<AppState>) -> Result<Json<ProjectsEnvelope>, ApiError> {
    let general = GeneralProjects::load(&state).await?;
    let projects = ProjectRecord::list_all(state.pool())
        .await?
        .into_iter()
        .map(|project| Ok(general.envelope(project)?.into()))
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Json(ProjectsEnvelope { projects }))
}

async fn ensure_project(
    State(state): State<AppState>,
    Json(payload): Json<EnsureProjectRequest>,
) -> Result<Json<ProjectEnvelope>, ApiError> {
    let repo_path = payload.git_repo_path.trim();
    let project = state
        .runtime()
        .ensure_project(
            if repo_path.is_empty() {
                &payload.git_repo_path
            } else {
                repo_path
            },
            payload.name.as_deref(),
        )
        .await?;

    if local_runtime::plugins::list(state.pool(), project.id)
        .await
        .is_err()
    {
        tracing::warn!("plugin discovery failed");
    }
    state.spawn_index_prewarm(PathBuf::from(&project.git_repo_path));
    Ok(Json(resolve_project_envelope(&state, project).await?))
}

/// Ensure the hidden "General" project that backs general-purpose ("scratch")
/// chats, keyed on the persistent chats root next to the database, and record
/// it in the general-project registry. Idempotent: repeated calls return the
/// same project. The frontend calls this to obtain the slug it navigates to
/// when opening a new chat, without ever adding it to the projects tree.
async fn ensure_general_project(
    State(state): State<AppState>,
) -> Result<Json<ProjectEnvelope>, ApiError> {
    let project = state.runtime().ensure_general_project().await?;
    state.spawn_index_prewarm(PathBuf::from(&project.git_repo_path));
    Ok(Json(resolve_project_envelope(&state, project).await?))
}

async fn get_project(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<ProjectEnvelope>, ApiError> {
    let project = ProjectRecord::get_by_identifier(state.pool(), &identifier)
        .await
        .map_err(|err| match err {
            sqlx::Error::RowNotFound => ApiError::NotFound,
            other => ApiError::Sqlx(other),
        })?;
    if local_runtime::plugins::list(state.pool(), project.id)
        .await
        .is_err()
    {
        tracing::warn!("plugin discovery failed");
    }
    state.spawn_index_prewarm(PathBuf::from(&project.git_repo_path));
    Ok(Json(resolve_project_envelope(&state, project).await?))
}

/// Build an envelope from raw workspace entries. Shared with the task-run
/// entries endpoint so both project and worktree listings use one shape.
pub(super) fn project_entries(entries: Vec<WorkspaceEntry>) -> ProjectEntriesEnvelope {
    ProjectEntriesEnvelope {
        entries: entries.into_iter().map(project_entry).collect(),
    }
}

pub(super) fn content_revision(content: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(content.as_bytes()))
}

pub(super) fn project_entry(entry: WorkspaceEntry) -> ProjectEntryResponse {
    ProjectEntryResponse {
        entry_type: match entry.entry_type {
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
            .map(|c| c.into_iter().map(project_entry).collect()),
    }
}

pub(super) fn project_file(file: WorkspaceFile) -> ProjectFileResponse {
    let revision = content_revision(&file.content);
    ProjectFileResponse {
        relative_path: file.relative_path,
        content: file.content,
        size: file.size,
        truncated: file.truncated,
        modified_at: format_system_time(file.modified),
        revision: Some(revision),
    }
}

const DEFAULT_MEDIA_LIMIT: usize = 2000;
const MAX_MEDIA_LIMIT: usize = 10_000;

/// Clamp a caller-supplied media `limit` into the supported range, defaulting
/// when absent. Shared so both media endpoints cap identically.
pub(super) fn media_limit(limit: Option<usize>) -> usize {
    limit
        .unwrap_or(DEFAULT_MEDIA_LIMIT)
        .clamp(1, MAX_MEDIA_LIMIT)
}

pub(super) fn media_item(entry: MediaEntry) -> MediaItemResponse {
    MediaItemResponse {
        relative_path: entry.relative_path,
        kind: entry.kind.as_str().to_string(),
        size: entry.size,
        modified_at: format_system_time(entry.modified),
    }
}

/// Build an envelope from a media listing. Shared with the task-run media
/// endpoint so both scopes return one shape.
pub(super) fn media_envelope(items: Vec<MediaEntry>, truncated: bool) -> MediaEnvelope {
    MediaEnvelope {
        items: items.into_iter().map(media_item).collect(),
        truncated,
    }
}

pub(super) async fn resolve_project_path(
    state: &AppState,
    identifier: &str,
) -> Result<(Uuid, PathBuf), ApiError> {
    let project = ProjectRecord::get_by_identifier(state.pool(), identifier).await?;
    Ok((project.id, PathBuf::from(&project.git_repo_path)))
}

async fn list_project_entries(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<ProjectEntriesQuery>,
) -> Result<Json<ProjectEntriesEnvelope>, ApiError> {
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let service = ProjectFileService::new(state.runtime(), project_path);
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
    let entries = if query.recursive {
        service
            .list_entries_recursive(query.relative_path.as_deref(), detail)
            .await?
    } else {
        service
            .list_entries(query.relative_path.as_deref(), detail)
            .await?
    };

    Ok(Json(project_entries(entries)))
}

async fn list_project_media(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<MediaQuery>,
) -> Result<Json<MediaEnvelope>, ApiError> {
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let service = ProjectFileService::new(state.runtime(), project_path);
    let (items, truncated) = service.list_media(media_limit(query.limit)).await?;
    Ok(Json(media_envelope(items, truncated)))
}

async fn read_project_file(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<ProjectFileQuery>,
) -> Result<Json<ProjectFileEnvelope>, ApiError> {
    if query.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'relative_path' is required".into(),
        ));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let project_root = project_path.to_string_lossy().to_string();
    let service = ProjectFileService::new(state.runtime(), project_path);
    let file =
        read_text_resolving(&service, &query.relative_path, &[project_root.as_str()]).await?;

    Ok(Json(ProjectFileEnvelope {
        file: project_file(file),
    }))
}

/// Path-based asset endpoint for HTML preview. Unlike `binary-file` (which uses
/// a query parameter), this puts the relative file path directly into the URL
/// so that relative URLs in served HTML (e.g. `<link href="style.css">`)
/// resolve naturally to sibling assets via the same endpoint.
async fn read_project_asset(
    State(state): State<AppState>,
    Path((project_id, relative_path)): Path<(String, String)>,
    Query(asset_query): Query<AssetQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    read_asset(
        &state,
        &AssetRoot::Project(project_id),
        &relative_path,
        &asset_query,
        &headers,
    )
    .await
}

async fn read_project_binary_file(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<ProjectFileQuery>,
    Query(preview): Query<AssetQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if query.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'relative_path' is required".into(),
        ));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let project_root = project_path.to_string_lossy().to_string();
    let service = ProjectFileService::new(state.runtime(), project_path);
    let binary_file =
        read_binary_resolving(&service, &query.relative_path, &[project_root.as_str()]).await?;

    stream_scoped_binary(binary_file, &preview, "private, max-age=3600", &headers).await
}

async fn write_project_binary_file(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    mut multipart: Multipart,
) -> Result<Json<WriteBinaryFileResponse>, ApiError> {
    let mut relative_path: Option<String> = None;
    let mut file_data: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(format!("failed to read multipart field: {e}")))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "relative_path" => {
                relative_path = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| ApiError::BadRequest(format!("failed to read path: {e}")))?,
                );
            }
            "file" => {
                file_data = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| ApiError::BadRequest(format!("failed to read file: {e}")))?
                        .to_vec(),
                );
            }
            _ => {}
        }
    }

    let relative_path = relative_path
        .ok_or_else(|| ApiError::BadRequest("relative_path field is required".into()))?;
    let data = file_data.ok_or_else(|| ApiError::BadRequest("file field is required".into()))?;

    if relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest("relative_path cannot be empty".into()));
    }

    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let binary_file = ProjectFileService::new(state.runtime(), project_path)
        .write_binary_file(&relative_path, data)
        .await?;

    Ok(Json(WriteBinaryFileResponse {
        relative_path: binary_file.relative_path,
        size: binary_file.size,
        mime_type: binary_file.mime_type,
    }))
}

async fn write_project_file(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<WriteProjectFileRequest>,
) -> Result<Json<ProjectFileEnvelope>, ApiError> {
    if payload.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest("relative_path is required".into()));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let project_root = project_path.to_string_lossy().to_string();
    let resolved = require_internal(&payload.relative_path, &project_root)?;
    let service = ProjectFileService::new(state.runtime(), project_path);
    let file = service
        .write_file_with_revision(
            &resolved,
            &payload.content,
            payload.expected_revision.as_deref(),
        )
        .await?;

    Ok(Json(ProjectFileEnvelope {
        file: project_file(file),
    }))
}

async fn delete_project_file(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<ProjectFileQuery>,
) -> Result<Json<DeleteProjectFileResponse>, ApiError> {
    if query.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'relative_path' is required".into(),
        ));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let project_root = project_path.to_string_lossy().to_string();
    let resolved = require_internal(&query.relative_path, &project_root)?;
    let deleted_path = ProjectFileService::new(state.runtime(), project_path)
        .delete_entry(&resolved)
        .await?;

    Ok(Json(DeleteProjectFileResponse { deleted_path }))
}

async fn create_project_directory(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<CreateDirectoryRequest>,
) -> Result<Json<CreateDirectoryResponse>, ApiError> {
    if payload.relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest("relative_path is required".into()));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let entry = ProjectFileService::new(state.runtime(), project_path)
        .create_directory(&payload.relative_path)
        .await?;

    Ok(Json(CreateDirectoryResponse {
        entry: project_entry(entry),
    }))
}

async fn rename_project_entry(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<RenameEntryRequest>,
) -> Result<Json<RenameEntryResponse>, ApiError> {
    if payload.old_relative_path.trim().is_empty() || payload.new_relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "old_relative_path and new_relative_path are required".into(),
        ));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let result = ProjectFileService::new(state.runtime(), project_path)
        .rename_entry(&payload.old_relative_path, &payload.new_relative_path)
        .await?;

    Ok(Json(RenameEntryResponse {
        new_relative_path: result,
    }))
}

async fn copy_project_entry(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<CopyEntryRequest>,
) -> Result<Json<CopyEntryResponse>, ApiError> {
    if payload.source_relative_path.trim().is_empty()
        || payload.dest_relative_path.trim().is_empty()
    {
        return Err(ApiError::BadRequest(
            "source_relative_path and dest_relative_path are required".into(),
        ));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let entry = ProjectFileService::new(state.runtime(), project_path)
        .copy_entry(&payload.source_relative_path, &payload.dest_relative_path)
        .await?;

    Ok(Json(CopyEntryResponse {
        entry: project_entry(entry),
    }))
}

/// Matching lines kept per file in a content search.
const CONTENT_MAX_LINES_PER_FILE: usize = 20;
const MAX_CONCURRENT_REPOSITORY_SEARCHES: usize = 2;

fn repository_search_semaphore() -> &'static Arc<Semaphore> {
    static SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEMAPHORE.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_REPOSITORY_SEARCHES)))
}

async fn search_project_files(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<ProjectSearchQuery>,
) -> Result<Json<ProjectSearchResponse>, ApiError> {
    use file_search_cache::{EntryFilter, SearchMatchType, SearchMode, SearchOptions, SearchSort};

    let needle = query.q.trim();
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let limit = query.limit.unwrap_or(10).clamp(1, 100);

    // Full-text content search: grouped line matches with highlight ranges.
    // This is stateless (a fresh repository walk), independent of the name cache.
    if query.kind.as_deref() == Some("content") {
        if needle.is_empty() {
            return Err(ApiError::BadRequest(
                "query parameter 'q' is required".into(),
            ));
        }
        let case_sensitive = match query.case.as_deref() {
            Some("sensitive") => Some(true),
            Some("insensitive") => Some(false),
            _ => None,
        };
        let sort = match query.sort.as_deref() {
            None | Some("relevance") => SearchSort::Relevance,
            Some("modified-desc") => SearchSort::ModifiedDesc,
            Some("modified-asc") => SearchSort::ModifiedAsc,
            Some("name-asc") => SearchSort::NameAsc,
            Some("name-desc") => SearchSort::NameDesc,
            Some("path-asc") => SearchSort::PathAsc,
            Some("path-desc") => SearchSort::PathDesc,
            Some(other) => {
                return Err(ApiError::BadRequest(format!(
                    "unknown sort order '{other}'"
                )));
            }
        };
        let permit = repository_search_semaphore()
            .clone()
            .acquire_owned()
            .await
            .map_err(|error| ApiError::Internal(format!("search semaphore closed: {error}")))?;
        let search_path = project_path.clone();
        let search_needle = needle.to_string();
        let outcome = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            file_search_cache::search_content_grouped(
                &search_path,
                &search_needle,
                case_sensitive,
                sort,
                limit,
                CONTENT_MAX_LINES_PER_FILE,
            )
        })
        .await
        .map_err(|error| ApiError::Internal(format!("content search task failed: {error}")))??;

        let results = outcome
            .hits
            .into_iter()
            .map(|hit| ProjectSearchResult {
                path: hit.path,
                is_file: true,
                match_type: "ContentMatch".to_string(),
                line_matches: hit
                    .matches
                    .into_iter()
                    .map(|m| ProjectLineMatch {
                        line_number: m.line_number,
                        line_content: m.line_content,
                        ranges: m.ranges,
                    })
                    .collect(),
                modified_at: hit.modified_at,
            })
            .collect();

        return Ok(Json(ProjectSearchResponse {
            results,
            total_files: outcome.total_files,
            total_line_matches: outcome.total_line_matches,
            truncated: outcome.truncated,
        }));
    }

    // Name/path search (default): resolves a known filename without scanning
    // file contents.
    let mode = match query.mode.as_deref() {
        Some("settings") => SearchMode::Settings,
        _ => SearchMode::TaskForm,
    };
    let entries = match (query.kind.as_deref(), query.files_only) {
        (Some("folder"), _) => EntryFilter::Folders,
        (_, Some(true)) => EntryFilter::Files,
        _ => EntryFilter::All,
    };
    let options = SearchOptions::new(limit).with_mode(mode).entries(entries);

    let search_results = state
        .runtime()
        .file_search_cache()
        .search(&project_path, needle, options)
        .await;

    let results = search_results
        .into_iter()
        .take(limit)
        .map(|r| ProjectSearchResult {
            path: r.path,
            is_file: r.is_file,
            match_type: match r.match_type {
                SearchMatchType::FileName => "FileName".to_string(),
                SearchMatchType::DirectoryName => "DirectoryName".to_string(),
                SearchMatchType::FullPath => "FullPath".to_string(),
                SearchMatchType::ContentMatch => "ContentMatch".to_string(),
            },
            line_matches: Vec::new(),
            modified_at: None,
        })
        .collect();

    Ok(Json(ProjectSearchResponse {
        results,
        total_files: 0,
        total_line_matches: 0,
        truncated: false,
    }))
}

async fn resolve_project_file(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<ResolveFileQuery>,
) -> Result<Json<ResolveFileResponse>, ApiError> {
    let name = query.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "query parameter 'name' is required".into(),
        ));
    }
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let resolved = resolve_in_root(&state, &project_path, &name).await;
    Ok(Json(ResolveFileResponse {
        root: resolved
            .is_some()
            .then(|| project_path.to_string_lossy().to_string()),
        relative_path: resolved,
    }))
}

async fn probe_project_paths(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(request): Json<server_contract::PathProbeRequest>,
) -> Result<Json<server_contract::PathProbeBatchResponse>, ApiError> {
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let candidates = vec![project_path.to_string_lossy().into_owned()];
    Ok(Json(
        super::path_link::probe_paths(&state, request, &candidates).await?,
    ))
}

/// Resolve `name` under a single workspace root through its name index. A
/// root that does not exist resolves to `None` instead of erroring, so
/// multi-root callers can skip deleted worktrees.
pub(super) async fn resolve_in_root(
    state: &AppState,
    root: &std::path::Path,
    name: &str,
) -> Option<String> {
    if !root.is_dir() {
        return None;
    }
    state
        .runtime()
        .file_search_cache()
        .resolve(root, name)
        .await
}

async fn reveal_in_finder(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<RevealInFinderRequest>,
) -> Result<StatusCode, ApiError> {
    let (_, project_path) = resolve_project_path(&state, &project_id).await?;
    let full_path = project_path.join(payload.relative_path.trim_start_matches('/'));

    if !full_path.starts_with(&project_path) {
        return Err(ApiError::BadRequest(
            "path is outside project boundary".into(),
        ));
    }

    let fs_service = filesystem::FilesystemService::new();
    tokio::task::spawn_blocking(move || -> Result<(), filesystem::FilesystemError> {
        fs_service.reveal_in_file_manager(&full_path)
    })
    .await
    .map_err(|e| ApiError::BadRequest(format!("spawn failed: {e}")))?
    .map_err(ApiError::Filesystem)?;

    Ok(StatusCode::NO_CONTENT)
}

mod issues {
    use super::*;
    use axum::{extract::rejection::JsonRejection, Extension};
    use chrono::{DateTime, Utc};
    use local_runtime::credentials::{CredentialIdentity, CredentialStore, KeychainCredentials};
    use reqwest::{Client, Url};
    use serde_json::{json, Value};
    use server_contract::{
        IssueAccountRequest, IssueAccountStatus, IssueProvider, ProjectIssue, ProjectIssuesQuery,
        ProjectIssuesResponse, SaveIssueAccountRequest,
    };
    use std::{process::Stdio, time::Duration};
    use tokio::io::AsyncReadExt;

    const TIMEOUT: Duration = Duration::from_secs(10);
    const PAGE_SIZE: usize = 100;
    const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
    const PROVIDERS: [IssueProvider; 3] = [
        IssueProvider::Github,
        IssueProvider::Linear,
        IssueProvider::Jira,
    ];

    pub(super) fn router(sources: Sources) -> Router<AppState> {
        Router::new()
            .route("/projects/:project_id/issues", get(list))
            .route(
                "/issue-accounts/:provider",
                get(status).put(save).delete(disconnect),
            )
            .layer(Extension(sources))
    }

    #[derive(Clone)]
    pub(super) struct Sources {
        credentials: Arc<dyn CredentialStore>,
        linear_url: String,
        #[cfg(test)]
        jira_url: Option<String>,
        #[cfg(test)]
        gh_path: Option<PathBuf>,
    }

    impl Default for Sources {
        fn default() -> Self {
            Self {
                credentials: Arc::new(KeychainCredentials),
                linear_url: "https://api.linear.app/graphql".into(),
                #[cfg(test)]
                jira_url: None,
                #[cfg(test)]
                gh_path: None,
            }
        }
    }

    fn http() -> Option<&'static Client> {
        static HTTP: OnceLock<Option<Client>> = OnceLock::new();
        HTTP.get_or_init(|| {
            Client::builder()
                .timeout(TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
    }

    fn keychain_error() -> ApiError {
        ApiError::Internal("issue account keychain operation failed".into())
    }

    impl Sources {
        async fn keychain<T: Send + 'static>(
            &self,
            provider: IssueProvider,
            action: impl FnOnce(&dyn CredentialStore, &CredentialIdentity) -> anyhow::Result<T>
                + Send
                + 'static,
        ) -> Result<T, ApiError> {
            let account = match provider {
                IssueProvider::Linear => "linear",
                IssueProvider::Jira => "jira",
                IssueProvider::Github => {
                    return Err(ApiError::BadRequest("GitHub is managed by gh".into()))
                }
            };
            let store = self.credentials.clone();
            tokio::task::spawn_blocking(move || {
                let key = CredentialIdentity::current("chro-issue-accounts", account)?;
                action(store.as_ref(), &key)
            })
            .await
            .map_err(|_| keychain_error())?
            .map_err(|_| keychain_error())
        }

        async fn load(&self, provider: IssueProvider) -> Option<SaveIssueAccountRequest> {
            let body = self
                .keychain(provider, |store, key| {
                    Ok(serde_json::from_str(&store.load(key)?)?)
                })
                .await
                .ok()?;
            validate(provider, body).ok()
        }
    }

    fn invalid_account() -> ApiError {
        ApiError::BadRequest("invalid issue account credentials".into())
    }

    fn validate(
        provider: IssueProvider,
        mut body: SaveIssueAccountRequest,
    ) -> Result<SaveIssueAccountRequest, ApiError> {
        body.token = body.token.trim().to_owned();
        if body.token.is_empty() || body.token.contains(char::is_control) {
            return Err(invalid_account());
        }
        match provider {
            IssueProvider::Github => {
                return Err(ApiError::BadRequest("GitHub is managed by gh".into()))
            }
            IssueProvider::Linear => {
                body.site_url = None;
                body.email = None;
            }
            IssueProvider::Jira => {
                let email = body.email.as_deref().unwrap_or_default().trim();
                let site = Url::parse(body.site_url.as_deref().unwrap_or_default().trim())
                    .map_err(|_| invalid_account())?;
                if !email.contains('@')
                    || email.contains([':', '\r', '\n'])
                    || site.scheme() != "https"
                    || site.host_str().is_none()
                    || !site.username().is_empty()
                    || site.password().is_some()
                    || site.path() != "/"
                    || site.query().is_some()
                    || site.fragment().is_some()
                {
                    return Err(invalid_account());
                }
                body.email = Some(email.to_owned());
                body.site_url = Some(site.origin().ascii_serialization());
            }
        }
        Ok(body)
    }

    fn account(provider: IssueProvider, account_label: Option<String>) -> IssueAccountStatus {
        IssueAccountStatus {
            provider,
            connected: account_label.is_some(),
            account_label,
        }
    }

    async fn save(
        Extension(sources): Extension<Sources>,
        Path(IssueAccountRequest { provider }): Path<IssueAccountRequest>,
        payload: Result<Json<SaveIssueAccountRequest>, JsonRejection>,
    ) -> Result<Json<IssueAccountStatus>, ApiError> {
        let body = validate(provider, payload.map_err(|_| invalid_account())?.0)?;
        // Verify before replacing a working account. Never forward service or store errors.
        let (label, _) = sources
            .external(provider, &body, None)
            .await
            .ok_or_else(invalid_account)?;
        sources
            .keychain(provider, move |store, key| {
                store.save(key, &serde_json::to_string(&body)?)
            })
            .await?;
        Ok(Json(account(provider, Some(label))))
    }

    async fn disconnect(
        Extension(sources): Extension<Sources>,
        Path(IssueAccountRequest { provider }): Path<IssueAccountRequest>,
    ) -> Result<Json<IssueAccountStatus>, ApiError> {
        sources
            .keychain(provider, |store, key| store.delete(key))
            .await?;
        Ok(Json(account(provider, None)))
    }

    async fn status(
        Extension(sources): Extension<Sources>,
        Path(IssueAccountRequest { provider }): Path<IssueAccountRequest>,
    ) -> Json<IssueAccountStatus> {
        Json(sources.lookup(provider, None).await.0)
    }

    async fn list(
        State(state): State<AppState>,
        Extension(sources): Extension<Sources>,
        Path(identifier): Path<String>,
        Query(mut query): Query<ProjectIssuesQuery>,
    ) -> Result<Json<ProjectIssuesResponse>, ApiError> {
        let project = ProjectRecord::get_by_identifier(state.pool(), &identifier).await?;
        query.q = query
            .q
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_owned);
        let selected = PROVIDERS
            .into_iter()
            .filter(|p| query.provider.is_none_or(|filter| filter == *p));
        let results = futures::future::join_all(
            selected.map(|p| sources.lookup(p, Some((&project.git_repo_path, &query)))),
        )
        .await;
        let mut providers = Vec::new();
        let mut issues = Vec::new();
        for (status, batch) in results {
            providers.push(status);
            issues.extend(batch);
        }
        let needle = query.q.as_deref().unwrap_or_default().to_lowercase();
        issues.retain(|i| {
            (!query.assigned_to_me || i.assigned_to_me)
                && (needle.is_empty()
                    || i.display_key.to_lowercase().contains(&needle)
                    || i.title.to_lowercase().contains(&needle))
        });
        issues.sort_by_key(|i| std::cmp::Reverse(i.updated_at));
        issues.truncate(query.limit.unwrap_or(30).min(PAGE_SIZE));
        Ok(Json(ProjectIssuesResponse { issues, providers }))
    }

    type Batch = (String, Vec<ProjectIssue>);

    impl Sources {
        async fn lookup(
            &self,
            provider: IssueProvider,
            request: Option<(&str, &ProjectIssuesQuery)>,
        ) -> (IssueAccountStatus, Vec<ProjectIssue>) {
            let fetch = async {
                if provider == IssueProvider::Github {
                    return self.github(request).await;
                }
                let body = self.load(provider).await?;
                self.external(provider, &body, request.map(|(_, query)| query))
                    .await
            };
            match tokio::time::timeout(TIMEOUT, fetch).await {
                Ok(Some((label, issues))) => (account(provider, Some(label)), issues),
                _ => (account(provider, None), Vec::new()),
            }
        }

        async fn external(
            &self,
            provider: IssueProvider,
            body: &SaveIssueAccountRequest,
            query: Option<&ProjectIssuesQuery>,
        ) -> Option<Batch> {
            match provider {
                IssueProvider::Linear => self.linear(&body.token, query).await,
                IssueProvider::Jira => self.jira(body, query).await,
                IssueProvider::Github => None,
            }
        }

        async fn gh(&self, repo: Option<&str>, args: &[&str]) -> Option<Value> {
            let mut cmd = process::tokio_command("gh");
            if let Some(dir) = repo {
                cmd.current_dir(dir);
            }
            #[cfg(test)]
            if let Some(path) = &self.gh_path {
                cmd.env("PATH", path);
            }
            let mut child = cmd
                .args(args)
                .env_remove("GH_REPO")
                .env("GH_PROMPT_DISABLED", "1")
                .env("GH_NO_UPDATE_NOTIFIER", "1")
                .env("GH_PAGER", "cat")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .ok()?;
            let mut bytes = Vec::new();
            child
                .stdout
                .take()?
                .take(MAX_RESPONSE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await
                .ok()?;
            if bytes.len() > MAX_RESPONSE_BYTES || !child.wait().await.ok()?.success() {
                return None;
            }
            serde_json::from_slice(&bytes).ok()
        }

        async fn github(&self, request: Option<(&str, &ProjectIssuesQuery)>) -> Option<Batch> {
            let user = self
                .gh(request.map(|(repo, _)| repo), &["api", "user"])
                .await?;
            let login = user["login"].as_str()?.to_owned();
            let Some((repo, query)) = request else {
                return Some((login, vec![]));
            };
            let number = query
                .q
                .as_deref()
                .and_then(|q| q.trim_start_matches('#').parse::<u64>().ok());
            let mut search = "sort:updated-desc".to_owned();
            if let Some(term) = query.q.as_ref().filter(|_| number.is_none()) {
                let term = term.trim_start_matches('#').replace(['"', '\\'], " ");
                search.push_str(&format!(" \"{term}\" in:title"));
            }
            let limit = PAGE_SIZE.to_string();
            let fields = "number,title,body,url,state,labels,assignees,updatedAt";
            let mut args = vec![
                "issue", "list", "--json", fields, "--limit", &limit, "--search", &search,
            ];
            if query.assigned_to_me {
                args.extend(["--assignee", "@me"]);
            }
            let data = self.gh(Some(repo), &args).await?;
            let mut issues: Vec<_> = data
                .as_array()?
                .iter()
                .filter_map(|row| github_issue(row, &login))
                .collect();
            // A title search does not match issue numbers. Fetch an older
            // exact match directly when it falls outside the recent page.
            if let Some(number) = number {
                let id = number.to_string();
                if !issues.iter().any(|issue| issue.id == id) {
                    if let Some(row) = self
                        .gh(Some(repo), &["issue", "view", &id, "--json", fields])
                        .await
                    {
                        issues.extend(github_issue(&row, &login));
                    }
                }
            }
            Some((login, issues))
        }
    }

    fn names(nodes: &Value) -> Vec<String> {
        nodes
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|node| node["name"].as_str().map(str::to_owned))
            .collect()
    }

    fn preview(body: &Value) -> String {
        body.as_str()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(280)
            .collect()
    }

    fn github_issue(row: &Value, login: &str) -> Option<ProjectIssue> {
        let url = row["url"].as_str()?;
        let repo = url.rsplit_once("/issues/")?.0.rsplit('/').next()?;
        let number = row["number"].as_u64()?;
        let mut users = row["assignees"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u["login"].as_str());
        let assignee = users.clone().next();
        let mine = users.any(|u| u.eq_ignore_ascii_case(login));
        Some(ProjectIssue {
            provider: IssueProvider::Github,
            id: number.to_string(),
            display_key: format!("#{number}"),
            title: row["title"].as_str()?.into(),
            body_preview: preview(&row["body"]),
            url: url.into(),
            state: row["state"].as_str()?.into(),
            labels: names(&row["labels"]),
            assignee: if mine { Some(login) } else { assignee }.map(str::to_owned),
            assigned_to_me: mine,
            repository_or_team: repo.into(),
            updated_at: row["updatedAt"].as_str()?.parse().ok()?,
        })
    }

    async fn read_json(request: reqwest::RequestBuilder) -> Option<Value> {
        let mut response = request.send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).ok()
    }

    const LINEAR_ISSUES: &str = r#"
        query ProjectIssues($first: Int!, $filter: IssueFilter!) {
            viewer { id name }
            issues(first: $first, orderBy: updatedAt, filter: $filter) {
                nodes {
                    id identifier title description url updatedAt
                    state { name } labels(first: 10) { nodes { name } }
                    assignee { id name } team { key }
                }
            }
        }"#;

    fn linear_filter(query: &ProjectIssuesQuery) -> Value {
        let mut filter = json!({});
        if query.assigned_to_me {
            filter["assignee"] = json!({"isMe":{"eq":true}});
        }
        if let Some(q) = &query.q {
            let mut terms = vec![json!({"title":{"containsIgnoreCase":q}})];
            let suffix = q.rsplit('-').next().unwrap_or(q);
            if let Ok(number) = suffix.parse::<u32>() {
                terms.push(json!({"number":{"eq":number}}));
            } else {
                terms.push(json!({"team":{"key":{"containsIgnoreCase":q}}}));
            }
            filter["or"] = Value::Array(terms);
        }
        filter
    }

    impl Sources {
        async fn linear(&self, token: &str, query: Option<&ProjectIssuesQuery>) -> Option<Batch> {
            let payload = match query {
                None => json!({"query":"query { viewer { id name } }"}),
                Some(q) => {
                    json!({"query":LINEAR_ISSUES, "variables":{"first":PAGE_SIZE, "filter":linear_filter(q)}})
                }
            };
            let mut auth = reqwest::header::HeaderValue::from_str(token).ok()?;
            auth.set_sensitive(true);
            let response = read_json(
                http()?
                    .post(&self.linear_url)
                    .header(reqwest::header::AUTHORIZATION, auth)
                    .json(&payload),
            )
            .await?;
            if response["errors"]
                .as_array()
                .is_some_and(|errors| !errors.is_empty())
            {
                return None;
            }
            let data = &response["data"];
            let viewer = data["viewer"]["id"].as_str()?;
            let label = data["viewer"]["name"].as_str().unwrap_or(viewer).to_owned();
            let issues = if query.is_some() {
                data["issues"]["nodes"]
                    .as_array()?
                    .iter()
                    .filter_map(|row| linear_issue(row, viewer))
                    .collect()
            } else {
                vec![]
            };
            Some((label, issues))
        }

        async fn jira(
            &self,
            body: &SaveIssueAccountRequest,
            query: Option<&ProjectIssuesQuery>,
        ) -> Option<Batch> {
            let site = body.site_url.as_deref()?;
            #[cfg(test)]
            let site = self.jira_url.as_deref().unwrap_or(site);
            let email = body.email.as_deref()?;
            let client = http()?;
            let user = read_json(
                client
                    .get(format!("{site}/rest/api/3/myself"))
                    .basic_auth(email, Some(&body.token)),
            )
            .await?;
            let viewer = user["accountId"].as_str()?;
            let label = user["displayName"].as_str().unwrap_or(viewer).to_owned();
            let Some(query) = query else {
                return Some((label, vec![]));
            };
            let payload = json!({
                "jql":jira_jql(query), "maxResults":PAGE_SIZE,
                "fields":["summary","description","status","labels","assignee","project","updated"]
            });
            let data = read_json(
                client
                    .post(format!("{site}/rest/api/3/search/jql"))
                    .basic_auth(email, Some(&body.token))
                    .json(&payload),
            )
            .await?;
            let issues = data["issues"]
                .as_array()?
                .iter()
                .filter_map(|row| jira_issue(row, viewer, site))
                .collect();
            Some((label, issues))
        }
    }

    fn linear_issue(row: &Value, viewer: &str) -> Option<ProjectIssue> {
        Some(ProjectIssue {
            provider: IssueProvider::Linear,
            id: row["id"].as_str()?.into(),
            display_key: row["identifier"].as_str()?.into(),
            title: row["title"].as_str()?.into(),
            body_preview: preview(&row["description"]),
            url: row["url"].as_str()?.into(),
            state: row["state"]["name"].as_str()?.into(),
            labels: names(&row["labels"]["nodes"]),
            assignee: row["assignee"]["name"].as_str().map(str::to_owned),
            assigned_to_me: row["assignee"]["id"].as_str() == Some(viewer),
            repository_or_team: row["team"]["key"].as_str()?.into(),
            updated_at: row["updatedAt"].as_str()?.parse().ok()?,
        })
    }

    fn jira_jql(query: &ProjectIssuesQuery) -> String {
        // Enhanced search requires a bounded query. Never splice raw search syntax into JQL.
        let mut jql = if query.assigned_to_me {
            "assignee = currentUser()".to_owned()
        } else {
            "created >= \"1970-01-01\"".to_owned()
        };
        if let Some(term) = &query.q {
            if term.split_once('-').is_some_and(|(team, number)| {
                team.starts_with(|c: char| c.is_ascii_alphabetic())
                    && team.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && !number.is_empty()
                    && number.chars().all(|c| c.is_ascii_digit())
            }) {
                jql.push_str(&format!(" AND key = \"{term}\""));
            } else if !term.chars().all(|c| c.is_ascii_digit()) {
                let words = term
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !words.is_empty() {
                    jql.push_str(&format!(" AND summary ~ \"{words}\""));
                }
            }
        }
        format!("{jql} ORDER BY updated DESC")
    }

    // Jira v3 descriptions are Atlassian Document Format trees.
    fn jira_preview(node: &Value) -> String {
        fn collect<'a>(node: &'a Value, out: &mut Vec<&'a str>) {
            if let Some(text) = node["text"].as_str().or_else(|| node.as_str()) {
                out.push(text);
            }
            if let Some(children) = node["content"].as_array() {
                for child in children {
                    collect(child, out);
                }
            }
        }
        let mut parts = Vec::new();
        collect(node, &mut parts);
        parts.join(" ").trim().chars().take(280).collect()
    }

    fn jira_issue(row: &Value, viewer: &str, site: &str) -> Option<ProjectIssue> {
        let fields = &row["fields"];
        let key = row["key"].as_str()?;
        let updated = fields["updated"].as_str()?;
        let updated_at = updated
            .parse::<DateTime<Utc>>()
            .or_else(|_| {
                DateTime::parse_from_str(updated, "%Y-%m-%dT%H:%M:%S%.f%z").map(|t| t.to_utc())
            })
            .ok()?;
        Some(ProjectIssue {
            provider: IssueProvider::Jira,
            id: row["id"].as_str()?.into(),
            display_key: key.into(),
            title: fields["summary"].as_str()?.into(),
            body_preview: jira_preview(&fields["description"]),
            url: format!("{site}/browse/{key}"),
            state: fields["status"]["name"].as_str()?.into(),
            labels: fields["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect(),
            assignee: fields["assignee"]["displayName"]
                .as_str()
                .map(str::to_owned),
            assigned_to_me: fields["assignee"]["accountId"].as_str() == Some(viewer),
            repository_or_team: fields["project"]["key"]
                .as_str()
                .or_else(|| key.split_once('-').map(|(team, _)| team))?
                .into(),
            updated_at,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::test_support::{self, MemoryCredentials};
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        fn isolated(app: &test_support::TestApp) -> Sources {
            Sources {
                credentials: Arc::new(MemoryCredentials::default()),
                gh_path: Some(app.dir.path().to_owned()),
                ..Sources::default()
            }
        }

        async fn rpc(
            router: &Router,
            method: &str,
            uri: &str,
            payload: Value,
            expected: StatusCode,
        ) -> Value {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            for secret in [
                "private-linear",
                "private-jira",
                "dev@example.org",
                "acme.atlassian.net",
            ] {
                assert!(!text.contains(secret));
            }
            if expected.is_success() {
                serde_json::from_slice(&bytes).unwrap()
            } else {
                Value::Null
            }
        }

        async fn get_json(router: &Router, uri: &str) -> Value {
            rpc(router, "GET", uri, Value::Null, StatusCode::OK).await
        }

        #[cfg(unix)]
        fn stub(app: &test_support::TestApp, script: &str) {
            use std::os::unix::fs::PermissionsExt;
            let file = app.dir.path().join("gh");
            std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn github_uses_project_path_and_matches_me_and_search() {
            let app = test_support::app().await;
            let project = app.project("repo").await;
            let router = router(isolated(&app)).with_state(app.state.clone());
            stub(
                &app,
                r##"
                [ -d .git ] || exit 1
                if [ "$*" = "api user" ]; then echo '{"login":"Alice"}'; exit; fi
                [ "$1 $2 $3" = "issue list --json" ] || exit 1
                echo "$*" >> calls
                echo '[{"number":1482,"title":"Fix Login","body":"redirect","url":"https://github.com/org/repo/issues/1482","state":"OPEN","labels":[{"name":"bug"}],"assignees":[{"login":"other"},{"login":"alice"}],"updatedAt":"2026-12-10T10:00:00Z"},
                       {"number":7,"title":"Other","url":"https://github.com/org/repo/issues/7","state":"OPEN","assignees":[{"login":"other"}],"updatedAt":"2026-12-11T10:00:00Z"}]'
            "##,
            );
            let uri = format!("/projects/{}/issues?provider=github", project.id);
            let mine = get_json(&router, &format!("{uri}&assigned_to_me=true")).await;
            assert_eq!(
                mine["providers"],
                json!([{"provider":"github","connected":true,"account_label":"Alice"}])
            );
            assert_eq!(mine["issues"].as_array().unwrap().len(), 1);
            let issue = &mine["issues"][0];
            assert_eq!(issue["display_key"], "#1482");
            assert_eq!(issue["repository_or_team"], "repo");
            assert_eq!(issue["assigned_to_me"], true);
            assert_eq!(issue["labels"], json!(["bug"]));
            assert_eq!(get_json(&router, &format!("{uri}&q=LOGIN")).await, mine);
            assert_eq!(get_json(&router, &format!("{uri}&q=%231482")).await, mine);
            let calls = std::fs::read_to_string(app.dir.path().join("repo/calls")).unwrap();
            assert!(calls.contains("--assignee @me"));
            assert!(calls.contains("--search") && calls.contains("LOGIN"));
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn missing_gh_auth_or_remote_and_absent_credentials_are_disconnected() {
            let app = test_support::app().await;
            let project = app.project("repo").await;
            let router = router(isolated(&app)).with_state(app.state.clone());
            for script in [
                None,
                Some("exit 4"),
                Some(r#"if [ "$1" = api ]; then echo '{"login":"me"}'; else exit 1; fi"#),
            ] {
                if let Some(script) = script {
                    stub(&app, script);
                }
                let data = get_json(&router, &format!("/projects/{}/issues", project.id)).await;
                assert_eq!(data["issues"], json!([]));
                let statuses = data["providers"].as_array().unwrap();
                assert_eq!(statuses.len(), 3);
                assert!(statuses
                    .iter()
                    .all(|s| s["connected"] == false && s["account_label"].is_null()));
            }
        }

        async fn linear_mock(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
            if headers["authorization"] != "private-linear" {
                return Json(json!({"errors":[{"message":"private-linear rejected"}]}));
            }
            let mut data = json!({"viewer":{"id":"me","name":"Dev"}});
            if body["query"].as_str().unwrap().contains("issues(") {
                if body["variables"]["filter"]["or"][0]["title"]["containsIgnoreCase"] == "reject" {
                    return Json(json!({"errors":[{"message":"private-linear rejected"}]}));
                }
                data["issues"] = json!({"nodes":[{"id":"a","identifier":"ENG-412","title":"Fix webhook",
                    "description":"Verify signature","url":"https://linear.app/org/issue/ENG-412",
                    "state":{"name":"Todo"},"team":{"key":"ENG"},"labels":{"nodes":[{"name":"security"}]},
                    "assignee":{"id":"me","name":"Dev"},"updatedAt":"2026-12-10T10:00:00Z"}]});
            }
            Json(json!({"data":data}))
        }

        fn jira_auth(headers: &HeaderMap) {
            use base64::Engine as _;
            let basic =
                base64::engine::general_purpose::STANDARD.encode("dev@example.org:private-jira");
            assert_eq!(headers["authorization"], format!("Basic {basic}"));
        }

        async fn jira_search(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
            jira_auth(&headers);
            assert!(body["jql"]
                .as_str()
                .unwrap()
                .ends_with("ORDER BY updated DESC"));
            Json(json!({"issues": [{
                "id": "77", "key": "OPS-88",
                "fields": {
                    "summary": "Invoice date",
                    "description": {"type":"doc","content":[
                        {"type":"paragraph","content":[{"type":"text","text":"Check UTC"}]}
                    ]},
                    "labels": ["pdf"], "project": {"key":"OPS"}, "status": {"name":"Doing"},
                    "assignee": {"displayName":"Person","accountId":"123"},
                    "updated": "2026-12-10T20:00:00.000+0900"
                }
            }]}))
        }

        async fn mock_sources(app: &test_support::TestApp) -> Sources {
            let mock = Router::new()
                .route("/graphql", post(linear_mock))
                .route(
                    "/rest/api/3/myself",
                    get(|headers: HeaderMap| async move {
                        jira_auth(&headers);
                        Json(json!({"accountId":"123","displayName":"Person"}))
                    }),
                )
                .route("/rest/api/3/search/jql", post(jira_search));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
            Sources {
                linear_url: format!("{url}/graphql"),
                jira_url: Some(url),
                ..isolated(app)
            }
        }

        #[test]
        fn external_filters_scope_assignment_and_keep_search_text_out_of_syntax() {
            let mut query = ProjectIssuesQuery {
                q: Some("OPS-88".into()),
                assigned_to_me: true,
                ..Default::default()
            };
            assert_eq!(linear_filter(&query)["assignee"]["isMe"]["eq"], true);
            assert_eq!(linear_filter(&query)["or"][1]["number"]["eq"], 88);
            assert_eq!(
                jira_jql(&query),
                r#"assignee = currentUser() AND key = "OPS-88" ORDER BY updated DESC"#
            );
            query.q = Some(r#"invoice" OR "x"#.into());
            assert_eq!(
                jira_jql(&query),
                r#"assignee = currentUser() AND summary ~ "invoice OR x" ORDER BY updated DESC"#
            );
        }

        #[tokio::test]
        async fn external_accounts_round_trip_and_merge_by_instant() {
            let app = test_support::app().await;
            let project = app.project("repo").await;
            let sources = mock_sources(&app).await;
            let router = router(sources.clone()).with_state(app.state.clone());
            for (path, body) in [
                ("/issue-accounts/linear", json!({"token":"private-linear"})),
                (
                    "/issue-accounts/jira",
                    json!({"token":"private-jira","site_url":"https://acme.atlassian.net/","email":"dev@example.org"}),
                ),
            ] {
                let saved = rpc(&router, "PUT", path, body, StatusCode::OK).await;
                assert_eq!(saved["connected"], true);
                assert_eq!(get_json(&router, path).await, saved);
            }
            let saved = sources.load(IssueProvider::Jira).await.unwrap();
            assert_eq!(
                saved.site_url.as_deref(),
                Some("https://acme.atlassian.net")
            );
            for file in ["chro.sqlite", "chro.sqlite-wal"] {
                let path = app.dir.path().join(file);
                if path.exists() {
                    let bytes = std::fs::read(path).unwrap();
                    for secret in [
                        "private-linear",
                        "private-jira",
                        "dev@example.org",
                        "acme.atlassian.net",
                    ] {
                        assert!(!bytes
                            .windows(secret.len())
                            .any(|window| window == secret.as_bytes()));
                    }
                }
            }
            let uri = format!("/projects/{}/issues", project.id);
            let result = get_json(&router, &uri).await;
            assert_eq!(result["providers"][1]["account_label"], "Dev");
            assert_eq!(result["providers"][2]["account_label"], "Person");
            let rows = result["issues"].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["display_key"], "OPS-88");
            assert_eq!(rows[0]["body_preview"], "Check UTC");
            assert_eq!(rows[0]["updated_at"], "2026-12-10T11:00:00Z");
            assert_eq!(rows[1]["display_key"], "ENG-412");
            assert_eq!(rows[1]["labels"], json!(["security"]));
            assert!(rows.iter().all(|i| i["assigned_to_me"] == true));
            assert_eq!(
                get_json(&router, &format!("{uri}?limit=1")).await["issues"],
                json!([rows[0]])
            );
            assert_eq!(
                get_json(&router, &format!("{uri}?q=WeBhOoK")).await["issues"],
                json!([rows[1]])
            );
            let rejected = get_json(&router, &format!("{uri}?q=reject")).await;
            assert_eq!(rejected["providers"][1]["connected"], false);
            assert_eq!(rejected["providers"][2]["connected"], true);
            for path in ["/issue-accounts/linear", "/issue-accounts/jira"] {
                let deleted = rpc(&router, "DELETE", path, Value::Null, StatusCode::OK).await;
                assert_eq!(deleted["connected"], false);
                assert_eq!(get_json(&router, path).await, deleted);
            }
            assert_eq!(get_json(&router, &uri).await["issues"], json!([]));
        }

        #[tokio::test]
        async fn rejected_credentials_never_echo_or_replace_the_saved_account() {
            let app = test_support::app().await;
            let router = router(mock_sources(&app).await).with_state(app.state.clone());
            let path = "/issue-accounts/linear";
            let saved = rpc(
                &router,
                "PUT",
                path,
                json!({"token":"private-linear"}),
                StatusCode::OK,
            )
            .await;
            rpc(
                &router,
                "PUT",
                path,
                json!({"token":"wrong"}),
                StatusCode::BAD_REQUEST,
            )
            .await;
            assert_eq!(get_json(&router, path).await, saved);
            let insecure = json!({
                "token": "private-jira",
                "site_url": "http://acme.atlassian.net",
                "email": "dev@example.org"
            });
            rpc(
                &router,
                "PUT",
                "/issue-accounts/jira",
                insecure,
                StatusCode::BAD_REQUEST,
            )
            .await;
            rpc(
                &router,
                "DELETE",
                "/issue-accounts/github",
                Value::Null,
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use db::models::ProjectRecord;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::content_revision;
    use crate::{routes::api_router, test_support};

    async fn call(app: &test_support::TestApp, request: Request<Body>) -> Value {
        let response = api_router(app.state.clone())
            .oneshot(request)
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Chats roots of older builds stay General (their chats stay out of the
    /// project list) but only the one keyed on this server's chats root is
    /// where new chats go, and every response says which one that is.
    #[tokio::test]
    async fn only_the_general_project_at_the_chats_root_is_current() {
        let app = test_support::app().await;
        let legacy_root = app.dir.path().join("old-build").join("chats");
        let legacy = ProjectRecord::ensure_with_name_hint(
            app.pool(),
            &legacy_root.to_string_lossy(),
            Some("General"),
        )
        .await
        .unwrap()
        .project;
        ProjectRecord::register_general_project(app.pool(), legacy.id)
            .await
            .unwrap();
        let repo = app.project("repo").await;

        let ensured = call(
            &app,
            Request::post("/rpc/projects/general")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(ensured["is_general"], true);
        assert_eq!(ensured["is_current_general"], true);
        let current = ensured["project"]["id"].as_str().unwrap().to_owned();

        let listed = call(
            &app,
            Request::get("/rpc/projects").body(Body::empty()).unwrap(),
        )
        .await;
        let flags = |id: &str| {
            let project = listed["projects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|project| project["id"] == id)
                .unwrap();
            (
                project["is_general"].clone(),
                project["is_current_general"].clone(),
            )
        };
        assert_eq!(flags(&current), (Value::Bool(true), Value::Bool(true)));
        assert_eq!(
            flags(&legacy.id.to_string()),
            (Value::Bool(true), Value::Bool(false))
        );
        assert_eq!(
            flags(&repo.id.to_string()),
            (Value::Bool(false), Value::Bool(false))
        );

        let single = call(
            &app,
            Request::get(format!("/rpc/projects/{}", legacy.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(single["is_current_general"], false);
    }

    #[test]
    fn content_revisions_are_stable_and_content_sensitive() {
        let first = content_revision("before");
        assert_eq!(first, content_revision("before"));
        assert_ne!(first, content_revision("after"));
        assert!(first.starts_with("sha256:"));
    }
}
