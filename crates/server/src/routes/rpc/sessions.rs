//! Executor session management endpoints.

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use db::{
    models::{ProjectRecord, TaskRecord},
    types::RunStatus,
};
use local_runtime::canonicalize_path;
pub(crate) use server_contract::{
    SessionSummaryEntry, SessionsResponse, TasksResponse, WorkspaceSessionsQuery,
};

use sqlx::{Pool, Row, Sqlite};
use uuid::Uuid;

use crate::{identifiers::resolve_project_id, ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/projects/:project_id/sessions", get(list_project_sessions))
}

/// Router for workspace-scoped session queries (mounted separately).
pub(super) fn sessions_by_workspace_router() -> Router<AppState> {
    Router::<AppState>::new()
        .route("/sessions", get(list_sessions_by_workspace))
        .route("/tasks", get(list_tasks_by_workspace))
}

async fn list_sessions_by_workspace(
    State(state): State<AppState>,
    Query(query): Query<WorkspaceSessionsQuery>,
) -> Result<Json<SessionsResponse>, ApiError> {
    let project_id = if let Some(id) = query.project_id {
        Some(id.into_uuid())
    } else if let Some(path) = &query.workspace_path {
        let normalized = canonicalize_path(path)
            .await
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let lookup_path = normalized.as_deref().unwrap_or(path);
        ProjectRecord::find_id_by_git_repo_path(state.pool(), lookup_path).await?
    } else {
        None
    };

    let Some(project_id) = project_id else {
        return Ok(Json(SessionsResponse { sessions: vec![] }));
    };

    let sessions = fetch_project_sessions(state.pool(), project_id).await?;
    Ok(Json(SessionsResponse { sessions }))
}

async fn list_tasks_by_workspace(
    State(state): State<AppState>,
    Query(query): Query<WorkspaceSessionsQuery>,
) -> Result<Json<TasksResponse>, ApiError> {
    let project_id = if let Some(id) = query.project_id {
        Some(id.into_uuid())
    } else if let Some(path) = &query.workspace_path {
        let normalized = canonicalize_path(path)
            .await
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let lookup_path = normalized.as_deref().unwrap_or(path);
        ProjectRecord::find_id_by_git_repo_path(state.pool(), lookup_path).await?
    } else {
        None
    };

    let Some(project_id) = project_id else {
        return Ok(Json(TasksResponse { tasks: vec![] }));
    };

    let tasks = TaskRecord::list_by_project(state.pool(), project_id).await?;
    Ok(Json(TasksResponse {
        tasks: super::wire::response(tasks)?,
    }))
}

async fn list_project_sessions(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<SessionsResponse>, ApiError> {
    let project_id = resolve_project_id(state.pool(), &identifier).await?;
    let sessions = fetch_project_sessions(state.pool(), project_id).await?;
    Ok(Json(SessionsResponse { sessions }))
}

async fn fetch_project_sessions(
    pool: &Pool<Sqlite>,
    project_id: Uuid,
) -> Result<Vec<SessionSummaryEntry>, ApiError> {
    let rows = sqlx::query(
        "SELECT
            ts.id AS session_id,
            ts.external_session_id,
            ts.prompt,
            ts.summary,
            ts.created_at AS session_created_at,
            ts.updated_at AS session_updated_at,
            tr.id AS run_id,
            tr.status AS run_status,
            tr.exit_code,
            t.id AS task_id,
            t.title AS task_title
         FROM task_sessions ts
         JOIN task_runs tr ON ts.task_run_id = tr.id
         JOIN task_records t ON tr.task_id = t.id
         WHERE t.project_id = ?
         ORDER BY ts.created_at DESC",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let session_id: Uuid = row.get("session_id");
        let task_id: Uuid = row.get("task_id");
        let run_id: Uuid = row.get("run_id");
        let status: RunStatus = row.get("run_status");
        let exit_code: Option<i32> = row.get("exit_code");
        let created_at: DateTime<Utc> = row.get("session_created_at");
        let updated_at: DateTime<Utc> = row.get("session_updated_at");

        sessions.push(SessionSummaryEntry {
            executor_session_id: session_id.into(),
            session_id: row.get("external_session_id"),
            prompt: row.get("prompt"),
            summary: row.get("summary"),
            task_id: task_id.into(),
            task_title: row.get("task_title"),
            task_attempt_id: run_id.into(),
            execution_process_id: run_id.into(),
            status: super::wire::response(status)?,
            exit_code,
            created_at,
            updated_at,
        });
    }

    Ok(sessions)
}
