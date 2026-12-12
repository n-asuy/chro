//! Approval workflow endpoints.

use axum::{
    extract::{Path, State},
    routing::{get, post},
    Json, Router,
};
use db::models::{TaskRecord, TaskRun};
use server_contract::{ApprovalActor, ApprovalRequest, ApprovalResponse, CreateApprovalRequest};
pub(crate) use server_contract::{
    ApprovalDetailResponse, ApprovalStatusResponse, ApprovalsListResponse,
};

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/approvals",
            get(list_pending_approvals).post(create_approval_request),
        )
        .route("/approvals/:id", get(get_approval))
        .route("/approvals/:id/respond", post(respond_to_approval))
}

async fn list_pending_approvals(
    State(state): State<AppState>,
) -> Result<Json<ApprovalsListResponse>, ApiError> {
    let mut pending = state.runtime().approvals().pending().await?;
    // Enrich each entry with its owning task. Pending counts are tiny; a
    // couple of lookups each is cheap and lets the CLI show task slugs
    // instead of raw run ids.
    for info in &mut pending {
        if let Ok(Some(run)) = TaskRun::find_by_id(state.pool(), info.task_run_id).await {
            info.task_id = Some(run.task_id);
            if let Ok(Some(task)) = TaskRecord::find_by_id(state.pool(), run.task_id).await {
                info.task_slug = task.slug;
            }
        }
    }
    Ok(Json(ApprovalsListResponse {
        pending: super::wire::response(pending)?,
    }))
}

async fn create_approval_request(
    State(state): State<AppState>,
    Json(payload): Json<CreateApprovalRequest>,
) -> Result<Json<ApprovalRequest>, ApiError> {
    let request = state
        .runtime()
        .approvals()
        .create(super::wire::request(payload)?)
        .await?;
    Ok(Json(super::wire::response(request)?))
}

async fn get_approval(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ApprovalDetailResponse>, ApiError> {
    let approvals = state.runtime().approvals();
    match approvals.status(&id).await? {
        Some(status) => {
            let request = approvals.request(&id).await?;
            Ok(Json(ApprovalDetailResponse {
                request: super::wire::response(request)?,
                status: super::wire::response(status)?,
            }))
        }
        None => Err(ApiError::NotFound),
    }
}

async fn respond_to_approval(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(mut payload): Json<ApprovalResponse>,
) -> Result<Json<ApprovalStatusResponse>, ApiError> {
    // `/rpc` is the app's own UI, so an answer here is the user's. Agents
    // answer through the operator API, where the server attributes them from
    // their session token; nothing a request claims can make it an agent's.
    payload.responded_by = ApprovalActor::User;
    let status = state
        .runtime()
        .approvals()
        .respond(&id, super::wire::request(payload)?)
        .await?;
    Ok(Json(ApprovalStatusResponse {
        status: super::wire::response(status)?,
    }))
}
