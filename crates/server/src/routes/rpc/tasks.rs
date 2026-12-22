//! Task CRUD and status update endpoints.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, patch, post},
    Json, Router,
};
use db::models::{TaskContextRef, TaskRecord};
use local_runtime::TaskService;
use server_contract::ContextRefsQuery;
pub(crate) use server_contract::{
    CreateTaskRequest, ReorderTasksRequest, SetTaskIconRequest, TaskContextRefsEnvelope,
    TaskEnvelope, TaskLastMessageResponse, TaskPendingQuestionResponse, UpdateTaskStatusRequest,
    UpdateTaskTitleRequest,
};

use server_contract::{
    PathProbeBatchResponse, PathProbeRequest, TaskExchangeTurn, TaskExchangeTurnsResponse,
};
use uuid::Uuid;

use super::context_refs::resolve_context_refs;
use crate::{identifiers::resolve_task_id, ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/tasks", post(create_task))
        .route("/tasks/reorder", post(reorder_tasks))
        .route("/tasks/:id/context-refs", get(list_task_context_refs))
        .route("/tasks/:id/referenced-by", get(list_task_referenced_by))
        .route("/tasks/:id", delete(delete_task))
        .route("/tasks/:id/delete-plan", get(get_task_delete_plan))
        .route("/tasks/:id/status", patch(update_task_status))
        .route("/tasks/:id/title", patch(update_task_title))
        .route("/tasks/:id/icon", post(set_task_icon))
        .route("/tasks/:id/last-message", get(get_task_last_message))
        .route("/tasks/:id/exchanges", get(list_task_exchanges))
        .route(
            "/tasks/:id/exchanges/:session_id",
            get(get_task_session_exchange),
        )
        .route(
            "/tasks/:id/pending-question",
            get(get_task_pending_question),
        )
        .route("/tasks/:id/probe-paths", post(probe_task_paths))
}

/// Probe path-like references from this task's conversation against the
/// task's candidate roots. See `path_link` for why link rendering resolves
/// up front, and `task_path_candidates` for why the scope is the task.
async fn probe_task_paths(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Json(request): Json<PathProbeRequest>,
) -> Result<Json<PathProbeBatchResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &task_id).await?;
    let candidates = super::task_runs::task_path_candidates(&state, task_id).await?;
    let direct = super::task_runs::task_read_path_candidates(&state, task_id).await?;
    Ok(Json(
        super::path_link::probe_paths_scoped(&state, request, &direct, &candidates).await?,
    ))
}

async fn create_task(
    State(state): State<AppState>,
    Json(payload): Json<CreateTaskRequest>,
) -> Result<Json<TaskEnvelope>, ApiError> {
    let CreateTaskRequest {
        project_id,
        title,
        description,
        prompt,
        context_refs,
    } = payload;
    let prompt_for_refs = prompt
        .as_deref()
        .or(description.as_deref())
        .unwrap_or_default();
    let context_refs = resolve_context_refs(state.pool(), prompt_for_refs, &context_refs).await?;
    let task = TaskService::new(state.runtime())
        .create_task(project_id.into(), title, description, prompt, context_refs)
        .await?;
    Ok(Json(TaskEnvelope {
        task: super::wire::response(task)?,
    }))
}

fn per_counterpart(query: &ContextRefsQuery) -> Result<bool, ApiError> {
    match query.per.as_deref() {
        None => Ok(false),
        Some("counterpart") => Ok(true),
        Some(other) => Err(ApiError::BadRequest(format!(
            "per must be `counterpart`, not {other:?}"
        ))),
    }
}

async fn list_task_context_refs(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
    Query(query): Query<ContextRefsQuery>,
) -> Result<Json<TaskContextRefsEnvelope>, ApiError> {
    let per_counterpart = per_counterpart(&query)?;
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let mut refs = TaskContextRef::list_by_task_id(state.pool(), task_id).await?;
    if per_counterpart {
        omit_boot_digests(&state, task_id, &mut refs).await?;
        refs = one_edge_per_counterpart(refs, |edge| edge.target_task_id);
    }
    Ok(Json(TaskContextRefsEnvelope {
        refs: super::wire::response(refs)?,
    }))
}

async fn list_task_referenced_by(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
    Query(query): Query<ContextRefsQuery>,
) -> Result<Json<TaskContextRefsEnvelope>, ApiError> {
    let per_counterpart = per_counterpart(&query)?;
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let mut refs = TaskContextRef::list_referencing_task_id(state.pool(), task_id).await?;
    if per_counterpart {
        omit_boot_digests(&state, task_id, &mut refs).await?;
        refs = one_edge_per_counterpart(refs, |edge| Some(edge.task_id));
    }
    Ok(Json(TaskContextRefsEnvelope {
        refs: super::wire::response(refs)?,
    }))
}

/// A spawned child received exactly one automatic session reference on
/// its first run. It remains in history, but the sidebar already gets the
/// relationship from the live delegate. Exclude the boot digest *before*
/// collapsing rows so a later explicit reference to that parent survives.
/// This also works for sessions created before transfers were supported.
async fn omit_boot_digests(
    state: &AppState,
    task_id: Uuid,
    refs: &mut Vec<TaskContextRef>,
) -> Result<(), ApiError> {
    if !refs
        .iter()
        .any(|r| r.kind == "session" && r.task_run_id.is_some())
    {
        return Ok(());
    }
    let boot: std::collections::HashSet<Uuid> = sqlx::query_scalar(
        "SELECT r.id FROM task_context_refs r
         JOIN task_context_refs d ON d.task_id = r.task_id AND d.kind = 'delegate'
             AND d.mode = 'digest' AND d.rowid < r.rowid
             AND COALESCE(json_extract(d.metadata_json, '$.boot_parent'), hex(d.target_task_id))
                 = hex(r.target_task_id)
         WHERE (r.task_id = ?1 OR r.target_task_id = ?1)
             AND r.kind = 'session' AND r.mode = 'transcript' AND r.sort_order = 0
             AND r.task_run_id = (SELECT id FROM task_runs WHERE task_id = r.task_id ORDER BY rowid LIMIT 1)",
    )
    .bind(task_id)
    .fetch_all(state.pool())
    .await?
    .into_iter()
    .collect();
    refs.retain(|r| !boot.contains(&r.id));
    Ok(())
}

/// Keeps the first edge of each kind to each counterpart (a session, or a
/// path when the edge names none), in the given order. A delegating session
/// gains a handoff edge per delivery, so its history holds hundreds of edges
/// to a handful of sessions; views that show one row per counterpart read
/// this instead of the whole history.
fn one_edge_per_counterpart(
    refs: Vec<TaskContextRef>,
    counterpart: impl Fn(&TaskContextRef) -> Option<Uuid>,
) -> Vec<TaskContextRef> {
    let mut seen = std::collections::HashSet::new();
    refs.into_iter()
        .filter(|edge| {
            seen.insert((
                edge.kind.clone(),
                counterpart(edge),
                counterpart(edge)
                    .is_none()
                    .then(|| edge.path.clone())
                    .flatten(),
            ))
        })
        .collect()
}

/// Responds once the delete has finished, worktree removal included. The
/// work runs on its own task, so a client that stops waiting (a reload, a
/// closed window) cannot leave the delete half done.
async fn delete_task(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<StatusCode, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    tokio::spawn(async move { TaskService::new(state.runtime()).delete_task(task_id).await })
        .await
        .map_err(|err| ApiError::Internal(format!("session delete task failed: {err}")))??;
    Ok(StatusCode::NO_CONTENT)
}

/// What deleting the session would remove, read by the confirmation dialog.
async fn get_task_delete_plan(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<server_contract::SessionDeletePlan>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let plan = TaskService::new(state.runtime())
        .delete_plan(task_id)
        .await?;
    Ok(Json(super::wire::response(plan)?))
}

async fn update_task_status(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
    Json(payload): Json<UpdateTaskStatusRequest>,
) -> Result<Json<TaskEnvelope>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let task = TaskService::new(state.runtime())
        .update_task_status(task_id, super::wire::request(payload.status)?)
        .await?;
    Ok(Json(TaskEnvelope {
        task: super::wire::response(task)?,
    }))
}

/// Return the most recent user prompt and assistant reply for a task, used by
/// the sidebar to preview the last conversation turn on hover. Either field is
/// `null` when that message type has not been produced yet.
async fn get_task_last_message(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<TaskLastMessageResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let exchange = state.runtime().task_last_exchange(task_id).await?;
    Ok(Json(TaskLastMessageResponse {
        user: exchange.user,
        assistant: exchange.assistant,
    }))
}

/// Character budget for the one-line prompt shown in the preview history
/// rail. Full prompts remain available from the per-session endpoint.
const TURN_PREVIEW_MAX_CHARS: usize = 280;
const TURN_LIST_MAX: usize = 100;

async fn list_task_exchanges(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<TaskExchangeTurnsResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let sessions = db::models::TaskSession::list_by_task_id(state.pool(), task_id).await?;
    let turns = sessions
        .iter()
        .rev()
        .filter_map(|session| {
            let prompt = session.prompt.as_deref().map(str::trim)?;
            if prompt.is_empty() {
                return None;
            }
            let user = if prompt.chars().count() > TURN_PREVIEW_MAX_CHARS {
                let truncated = prompt
                    .chars()
                    .take(TURN_PREVIEW_MAX_CHARS)
                    .collect::<String>();
                format!("{}…", truncated.trim_end())
            } else {
                prompt.to_owned()
            };
            Some(TaskExchangeTurn {
                session_id: session.id,
                user,
                created_at: session.created_at,
            })
        })
        .take(TURN_LIST_MAX)
        .collect();
    Ok(Json(TaskExchangeTurnsResponse { turns }))
}

async fn get_task_session_exchange(
    State(state): State<AppState>,
    Path((identifier, session_id)): Path<(String, Uuid)>,
) -> Result<Json<TaskLastMessageResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let exchange = state
        .runtime()
        .task_session_exchange(task_id, session_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(TaskLastMessageResponse {
        user: exchange.user,
        assistant: exchange.assistant,
    }))
}

/// Return the approval request the task's running agent is currently blocked
/// on, if any (`awaiting_input` on the task record signals its existence).
/// Includes `tool_input`, so the hover preview can show the AskUserQuestion
/// question text without opening the session.
async fn get_task_pending_question(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
) -> Result<Json<TaskPendingQuestionResponse>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let runs = db::models::TaskRun::list_by_task_id(state.pool(), task_id).await?;
    let mut approval = None;
    for run in runs
        .iter()
        .filter(|run| run.status == db::types::RunStatus::Running)
    {
        if let Some(request) = state
            .runtime()
            .approvals()
            .pending_request_for_run(run.id)
            .await?
        {
            approval = Some(request);
            break;
        }
    }
    Ok(Json(TaskPendingQuestionResponse {
        approval: super::wire::response(approval)?,
    }))
}

async fn update_task_title(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
    Json(payload): Json<UpdateTaskTitleRequest>,
) -> Result<Json<TaskEnvelope>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    let task = TaskService::new(state.runtime())
        .update_task_title(task_id, payload.title)
        .await?;
    Ok(Json(TaskEnvelope {
        task: super::wire::response(task)?,
    }))
}

/// A person chooses the session's icon (or clears it). Names outside the
/// icon set are refused rather than stored.
async fn set_task_icon(
    State(state): State<AppState>,
    Path(identifier): Path<String>,
    Json(payload): Json<SetTaskIconRequest>,
) -> Result<Json<TaskEnvelope>, ApiError> {
    let task_id = resolve_task_id(state.pool(), &identifier).await?;
    if let Some(icon) = payload.icon.as_deref() {
        if !executors::session_title::is_task_icon(icon) {
            return Err(ApiError::BadRequest(format!(
                "unknown session icon: {icon:?}"
            )));
        }
    }
    TaskRecord::set_icon(state.pool(), task_id, payload.icon.as_deref()).await?;
    state.runtime().events().task_changed(task_id).await;
    let task = TaskRecord::get(state.pool(), task_id).await?;
    Ok(Json(TaskEnvelope {
        task: super::wire::response(task)?,
    }))
}

async fn reorder_tasks(
    State(state): State<AppState>,
    Json(payload): Json<ReorderTasksRequest>,
) -> Result<StatusCode, ApiError> {
    let updates: Vec<(Uuid, i32)> = payload
        .tasks
        .iter()
        .map(|entry| (entry.id.into(), entry.sort_order))
        .collect();
    TaskService::new(state.runtime())
        .reorder_tasks(&updates)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod icon_tests {
    use axum::{body::Body, http::Request};
    use serde_json::{json, Value};
    use tower::ServiceExt;

    use super::{StatusCode, TaskRecord};
    use crate::{routes::api_router, test_support};

    async fn post_icon(
        app: &test_support::TestApp,
        task: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = api_router(app.state.clone())
            .oneshot(
                Request::post(format!("/rpc/tasks/{task}/icon"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn a_person_sets_and_clears_a_session_icon() {
        let app = test_support::app().await;
        let project = app.project("repo").await;
        let task = app.task(&project, "Fix the login bug").await;

        let (status, body) = post_icon(&app, &task.id.to_string(), json!({"icon": "bug"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["task"]["icon"], "bug");
        let stored = TaskRecord::get(app.pool(), task.id).await.unwrap();
        assert_eq!(stored.icon.as_deref(), Some("bug"));

        let (status, body) = post_icon(&app, &task.id.to_string(), json!({"icon": null})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["task"]["icon"], Value::Null);
    }

    #[tokio::test]
    async fn an_unknown_icon_or_session_is_refused() {
        let app = test_support::app().await;
        let project = app.project("repo").await;
        let task = app.task(&project, "Fix the login bug").await;

        let (status, _) = post_icon(&app, &task.id.to_string(), json!({"icon": "spaceship"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(TaskRecord::get(app.pool(), task.id)
            .await
            .unwrap()
            .icon
            .is_none());

        let (status, _) = post_icon(
            &app,
            &uuid::Uuid::new_v4().to_string(),
            json!({"icon": "leaf"}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[cfg(test)]
mod context_ref_tests {
    use axum::{body::Body, http::Request};
    use db::models::{TaskContextRef, TaskContextRefInput};
    use serde_json::Value;
    use tower::ServiceExt;

    use super::StatusCode;
    use crate::{routes::api_router, test_support};

    async fn get(app: &test_support::TestApp, path: String) -> (StatusCode, Value) {
        let response = api_router(app.state.clone())
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn kinds_and_targets(body: &Value) -> Vec<(String, String)> {
        body["refs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|edge| {
                (
                    edge["kind"].as_str().unwrap().to_string(),
                    edge["target_task_id"]
                        .as_str()
                        .or(edge["task_id"].as_str())
                        .unwrap()
                        .to_string(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn reparent_preserves_explicit_first_reference_after_a_failed_spawn() {
        use db::{models::TaskRun, types::RunStatus};
        let app = test_support::app().await;
        let project = app.project("failed-digest").await;
        let old = app.task(&project, "Old").await.id;
        let new = app.task(&project, "New").await.id;
        let child = app.task(&project, "Child").await.id;
        TaskContextRef::insert_for_task(
            app.pool(),
            child,
            None,
            None,
            &TaskContextRefInput::delegate(old, None),
            0,
        )
        .await
        .unwrap();
        // The delegated launch failed before creating a run. The user
        // referenced an unrelated session on the first successful attempt.
        let mut run = TaskRun::new_local(child, None);
        run.status = RunStatus::Completed;
        run.insert(app.pool()).await.unwrap();
        let explicit = TaskContextRef::insert_for_task(
            app.pool(),
            child,
            None,
            Some(run.id),
            &TaskContextRefInput::session(new, None),
            0,
        )
        .await
        .unwrap();
        let path = format!("/rpc/tasks/{child}/context-refs?per=counterpart");
        let service = local_runtime::TaskService::new(app.state.runtime());
        for transfer in [None, Some((old, new)), Some((new, old))] {
            if let Some((from, to)) = transfer {
                assert!(service.reparent(child, Some(from), to).await.unwrap());
            }
            let (_, body) = get(&app, path.clone()).await;
            assert!(body["refs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == explicit.id.to_string()));
        }
    }

    #[tokio::test]
    async fn reparent_skips_only_the_spawn_digest_in_both_sidebar_directions() {
        use db::{models::TaskRun, types::RunStatus};
        let app = test_support::app().await;
        let project = app.project("digest").await;
        let old = app.task(&project, "Old").await.id;
        let new = app.task(&project, "New").await.id;
        let child = app.task(&project, "Child").await.id;
        TaskContextRef::insert_for_task(
            app.pool(),
            child,
            None,
            None,
            &TaskContextRefInput::delegate(old, None),
            0,
        )
        .await
        .unwrap();
        let add_ref = || async {
            let mut run = TaskRun::new_local(child, None);
            run.status = RunStatus::Completed;
            run.insert(app.pool()).await.unwrap();
            TaskContextRef::insert_for_task(
                app.pool(),
                child,
                None,
                Some(run.id),
                &TaskContextRefInput::session(old, None),
                0,
            )
            .await
            .unwrap()
        };
        let boot = add_ref().await;
        let out = format!("/rpc/tasks/{child}/context-refs");
        let inbound = format!("/rpc/tasks/{old}/referenced-by");
        let test_app = &app;
        let sidebar = |path: String| async move {
            let (status, body) = get(test_app, format!("{path}?per=counterpart")).await;
            assert_eq!(status, StatusCode::OK);
            body["refs"].as_array().unwrap().clone()
        };
        for path in [&out, &inbound] {
            let refs = sidebar(path.clone()).await;
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0]["kind"], "delegate");
        }
        assert!(local_runtime::TaskService::new(app.state.runtime())
            .reparent(child, Some(old), new)
            .await
            .unwrap());
        assert!(sidebar(inbound.clone()).await.is_empty());
        let explicit = add_ref().await;
        for path in [out, inbound] {
            let refs = sidebar(path.clone()).await;
            let link = refs.iter().find(|r| r["kind"] == "session").unwrap();
            assert_eq!(link["id"], explicit.id.to_string());
            let (_, all) = get(&app, path).await;
            assert!(all["refs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == boot.id.to_string()));
        }
    }

    /// A delegating session gains a handoff edge per delivery; the
    /// per-counterpart view keeps one edge per kind and session.
    #[tokio::test]
    async fn repeated_edges_to_one_session_collapse_per_counterpart() {
        let app = test_support::app().await;
        let project = app.project("repo").await;
        let parent = app.task(&project, "Parent").await;
        let first = app.task(&project, "First child").await;
        let second = app.task(&project, "Second child").await;
        let handoff = |child: uuid::Uuid| {
            let info = db::models::HandoffInfo {
                run_id: uuid::Uuid::new_v4(),
                commit: None,
                branch: None,
                delivered: true,
            };
            TaskContextRefInput::handoff(child, info, Some("child".into()))
        };
        for (order, input) in [
            handoff(first.id),
            handoff(second.id),
            handoff(first.id),
            TaskContextRefInput::session(first.id, None),
            handoff(second.id),
        ]
        .iter()
        .enumerate()
        {
            TaskContextRef::insert_for_task(
                app.pool(),
                parent.id,
                None,
                None,
                input,
                i32::try_from(order).unwrap(),
            )
            .await
            .unwrap();
        }

        let (status, all) = get(&app, format!("/rpc/tasks/{}/context-refs", parent.id)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(all["refs"].as_array().unwrap().len(), 5);

        let (status, collapsed) = get(
            &app,
            format!("/rpc/tasks/{}/context-refs?per=counterpart", parent.id),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let first_id = first.id.to_string();
        let second_id = second.id.to_string();
        assert_eq!(
            kinds_and_targets(&collapsed),
            [
                ("handoff".to_string(), first_id.clone()),
                ("handoff".to_string(), second_id),
                ("session".to_string(), first_id),
            ]
        );

        let (status, incoming) = get(
            &app,
            format!("/rpc/tasks/{}/referenced-by?per=counterpart", first.id),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(incoming["refs"].as_array().unwrap().len(), 2);

        let (status, _) = get(
            &app,
            format!("/rpc/tasks/{}/context-refs?per=edge", parent.id),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
