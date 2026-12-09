//! Merge record management endpoints (merged from api.rs).

use axum::{
    extract::{Path, State},
    routing::{get, patch, post},
    Json, Router,
};
use db::{
    models::{TaskMerge, TaskRecord},
    types::{MergeStatus, TaskStatus},
};
use runtime::{Runtime, RuntimeError, TaskService};
use serde::{Deserialize, Serialize};
use sqlx::Error as SqlxError;
use uuid::Uuid;

use crate::{identifiers::resolve_task_id, ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/merges", post(create_merge_record))
        .route("/merges/:id/status", patch(update_merge_status))
        .route("/merges/:id/revert", post(revert_merge_record))
        .route("/tasks/:task_id/merges", get(list_task_merges))
}

#[derive(Debug, Serialize)]
struct MergeEnvelope {
    merge: TaskMerge,
}

#[derive(Debug, Serialize)]
struct MergeListResponse {
    merges: Vec<TaskMerge>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CreateMergeRequest {
    Direct {
        task_id: Uuid,
        target_branch: String,
        merge_commit: String,
    },
    Pr {
        task_id: Uuid,
        target_branch: String,
        pr_number: i64,
        pr_url: String,
    },
}

#[derive(Debug, Deserialize)]
struct UpdateMergeStatusRequest {
    status: MergeStatus,
    merge_commit_sha: Option<String>,
}

async fn list_task_merges(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<MergeListResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    TaskRecord::get(state.pool(), task_id).await?;
    let merges = TaskMerge::find_by_task(state.pool(), task_id).await?;
    Ok(Json(MergeListResponse { merges }))
}

async fn create_merge_record(
    State(state): State<AppState>,
    Json(payload): Json<CreateMergeRequest>,
) -> Result<Json<MergeEnvelope>, ApiError> {
    let merge = match payload {
        CreateMergeRequest::Direct {
            task_id,
            target_branch,
            merge_commit,
        } => {
            let branch = target_branch.trim();
            let commit = merge_commit.trim();
            if branch.is_empty() {
                return Err(ApiError::BadRequest("target_branch is required".into()));
            }
            if commit.is_empty() {
                return Err(ApiError::BadRequest("merge_commit is required".into()));
            }
            let task = TaskRecord::get(state.pool(), task_id).await?;
            let record = TaskMerge::create_direct(
                state.pool(),
                task.id,
                branch.to_string(),
                commit.to_string(),
            )
            .await?;
            TaskRecord::update_status(state.pool(), task.id, TaskStatus::Completed).await?;
            state.runtime().session_merged(task.id);
            record
        }
        CreateMergeRequest::Pr {
            task_id,
            target_branch,
            pr_number,
            pr_url,
        } => {
            if target_branch.trim().is_empty() {
                return Err(ApiError::BadRequest("target_branch is required".into()));
            }
            if pr_url.trim().is_empty() {
                return Err(ApiError::BadRequest("pr_url is required".into()));
            }
            let task = TaskRecord::get(state.pool(), task_id).await?;
            let record = TaskMerge::create_pr(
                state.pool(),
                task.id,
                target_branch.trim().to_string(),
                pr_number,
                pr_url.trim().to_string(),
            )
            .await?;
            state.runtime().merge_auto_archive().wake_poller();
            record
        }
    };

    Ok(Json(MergeEnvelope { merge }))
}

async fn update_merge_status(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(payload): Json<UpdateMergeStatusRequest>,
) -> Result<Json<MergeEnvelope>, ApiError> {
    let update = match TaskService::new(state.runtime())
        .record_pr_status(id, payload.status, payload.merge_commit_sha)
        .await
    {
        Ok(update) => update,
        Err(RuntimeError::Sqlx(SqlxError::RowNotFound)) => return Err(ApiError::NotFound),
        Err(err) => return Err(err.into()),
    };
    Ok(Json(MergeEnvelope {
        merge: update.merge,
    }))
}

async fn revert_merge_record(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<MergeEnvelope>, ApiError> {
    let merge = match TaskMerge::mark_reverted(state.pool(), id).await {
        Ok(merge) => merge,
        Err(SqlxError::RowNotFound) => return Err(ApiError::NotFound),
        Err(err) => return Err(ApiError::Sqlx(err)),
    };

    let task = TaskRecord::get(state.pool(), merge.task_id).await?;
    if matches!(task.status, TaskStatus::Completed) {
        TaskRecord::update_status(state.pool(), task.id, TaskStatus::InProgress).await?;
    }

    Ok(Json(MergeEnvelope { merge }))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use db::types::ArchiveReason;

    use super::*;
    use crate::test_support;

    async fn archived(app: &test_support::TestApp, task_id: Uuid) -> TaskRecord {
        for _ in 0..200 {
            let task = TaskRecord::get(app.pool(), task_id).await.unwrap();
            if task.archived_at.is_some() {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the session was never archived");
    }

    async fn set_status(app: &test_support::TestApp, merge_id: Uuid, status: MergeStatus) {
        let _ = update_merge_status(
            State(app.state.clone()),
            Path(merge_id),
            Json(UpdateMergeStatusRequest {
                status,
                merge_commit_sha: None,
            }),
        )
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pull_request_marked_merged_archives_the_session_once() {
        let app = test_support::app().await;
        app.state
            .runtime()
            .update_config(|config| config.auto_archive_after_merge = true)
            .await
            .unwrap();
        let project = app.project("repo").await;
        let task = app.task(&project, "pr work").await;
        let Json(created) = create_merge_record(
            State(app.state.clone()),
            Json(CreateMergeRequest::Pr {
                task_id: task.id,
                target_branch: "main".into(),
                pr_number: 5,
                pr_url: "https://github.com/o/r/pull/5".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            TaskRecord::get(app.pool(), task.id)
                .await
                .unwrap()
                .merge_state,
            Some(MergeStatus::Open)
        );

        set_status(&app, created.merge.id, MergeStatus::Merged).await;
        let task_now = archived(&app, task.id).await;
        assert_eq!(task_now.archive_reason, Some(ArchiveReason::Merged));
        assert_eq!(task_now.merge_state, Some(MergeStatus::Merged));

        // Restored by hand, a repeated "merged" must not archive it again.
        TaskService::new(app.state.runtime())
            .update_task_status(task.id, TaskStatus::Completed)
            .await
            .unwrap();
        set_status(&app, created.merge.id, MergeStatus::Merged).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            TaskRecord::get(app.pool(), task.id)
                .await
                .unwrap()
                .archived_at,
            None
        );
    }

    #[tokio::test]
    async fn an_unknown_merge_record_is_not_found() {
        let app = test_support::app().await;
        let result = update_merge_status(
            State(app.state.clone()),
            Path(Uuid::new_v4()),
            Json(UpdateMergeStatusRequest {
                status: MergeStatus::Merged,
                merge_commit_sha: None,
            }),
        )
        .await;
        assert!(matches!(result, Err(ApiError::NotFound)));
    }
}
