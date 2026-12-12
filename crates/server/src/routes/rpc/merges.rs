//! A session's merge records. They are written by chro's own merge and by the
//! pull request tracker.

use axum::{
    extract::{Path, State},
    routing::get,
    Json, Router,
};
use db::models::{TaskMerge, TaskRecord};
pub(crate) use server_contract::MergeListResponse;

use crate::{identifiers::resolve_task_id, ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/tasks/:task_id/merges", get(list_task_merges))
}

async fn list_task_merges(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<MergeListResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    TaskRecord::get(state.pool(), task_id).await?;
    let merges = TaskMerge::find_by_task(state.pool(), task_id).await?;
    Ok(Json(MergeListResponse {
        merges: super::wire::response(merges)?,
    }))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use db::types::{ArchiveReason, MergeStatus, TaskStatus};
    use local_runtime::TaskService;
    use uuid::Uuid;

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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pull_request_seen_merged_archives_the_session_once() {
        let app = test_support::app().await;
        app.state
            .runtime()
            .update_config(|config| config.auto_archive_after_merge = true)
            .await
            .unwrap();
        let project = app.project("repo").await;
        let task = app.task(&project, "pr work").await;
        let merge = TaskMerge::create_pr(
            app.pool(),
            task.id,
            "main",
            5,
            "https://github.com/o/r/pull/5",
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

        let service = TaskService::new(app.state.runtime());
        service
            .record_pr_status(merge.id, MergeStatus::Merged, None)
            .await
            .unwrap();
        let task_now = archived(&app, task.id).await;
        assert_eq!(task_now.archive_reason, Some(ArchiveReason::Merged));
        assert_eq!(task_now.merge_state, Some(MergeStatus::Merged));

        // Restored by hand, a repeated "merged" must not archive it again.
        service
            .update_task_status(task.id, TaskStatus::Completed)
            .await
            .unwrap();
        service
            .record_pr_status(merge.id, MergeStatus::Merged, None)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            TaskRecord::get(app.pool(), task.id)
                .await
                .unwrap()
                .archived_at,
            None
        );
    }
}
