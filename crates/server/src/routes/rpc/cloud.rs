//! Session transport endpoints. The instance gateway owns caller authentication;
//! these routes are served by the same protected server as the ordinary RPC API.
use crate::{operator::DeviceCaller, ApiError, AppState};
use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Json, Router,
};
use db::models::SessionLocation;
use executors::AgentExecutionExt;
use local_runtime::cloud;
use local_runtime::{StartExecutionSessionParams, TaskService};
use serde_json::{json, Value};
use server_contract::{
    AgentSessionFile, CloudDiffResponse, CloudLoginResponse, CloudLogoutResponse, CloudResolution,
    CloudResultResponse, CloudScreenResponse, CloudSnapshotResponse, CloudStartRequest as Start,
    CloudStartResponse, CloudStatus, CloudTurnRecord, EmptyResponse,
};
use server_contract::{AgentSessionQuery, Resolution};
use server_contract::{
    CloudLogCursor as LogCursor, CloudMove as Move, CloudSignInAction as SignInAction,
    CloudStatusQuery as StatusQuery,
};
use server_contract::{ExecutionLocation, SessionLocationResponse};
use uuid::Uuid;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/cloud/status", get(status))
        .route("/cloud/login", post(login))
        .route("/cloud/logout", post(logout))
        .route("/cloud/cancel", post(cancel))
        .route("/cloud/repositories/:id/start", post(start))
        .route("/cloud/sessions/:task_id", get(session))
        .route("/cloud/sessions/:task_id/screen", post(screen))
        .route(
            "/cloud/sessions/:task_id/agent-sign-in",
            get(agent_sign_in_status),
        )
        .route(
            "/cloud/sessions/:task_id/agent-sign-in/:agent/:action",
            post(agent_sign_in_action),
        )
        .route("/cloud/runs/:id/snapshot", get(snapshot))
        .route("/cloud/runs/:id/result", post(result))
        .route(
            "/cloud/sessions/:task_id/waiting-result",
            get(waiting_result),
        )
        .route(
            "/cloud/sessions/:task_id/waiting-result/resolution",
            post(resolve),
        )
        .route("/cloud/sessions/:task_id/location", post(move_session))
        .route(
            "/cloud/sessions/:task_id/agent-session",
            get(export_agent_session).put(import_agent_session),
        )
        .route("/cloud/runs/:id/diff", get(diff))
}

/// A paired device never gets the sign-in link: the sign-in it belongs to
/// finishes on this computer, so on a phone the link has no use.
async fn status(
    device: DeviceCaller,
    Query(query): Query<StatusQuery>,
) -> Result<Json<CloudStatus>, ApiError> {
    let mut status =
        cloud::status(query.check_credentials || settings::cloud_sessions_beta_enabled()).await;
    if device.is_some() {
        status.sign_in_url = None;
    }
    Ok(Json(super::wire::response(status)?))
}

async fn login() -> Result<Json<CloudLoginResponse>, ApiError> {
    // An unsuccessful attempt must not retain a previous account credential.
    cloud::sign_out()
        .await
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    cloud::begin_sign_in()
        .await
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    Ok(Json(CloudLoginResponse { started: true }))
}

async fn cancel() -> Result<Json<EmptyResponse>, ApiError> {
    cloud::sign_out()
        .await
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    cloud::cancel_sign_in().await;
    Ok(Json(EmptyResponse {}))
}

async fn logout() -> Result<Json<CloudLogoutResponse>, ApiError> {
    cloud::sign_out()
        .await
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    Ok(Json(CloudLogoutResponse { signed_in: false }))
}

async fn location(state: &AppState, task_id: Uuid) -> Result<ExecutionLocation, ApiError> {
    Ok(SessionLocation::get(state.pool(), task_id)
        .await?
        .unwrap_or_default())
}

async fn in_cloud(state: &AppState, task_id: Uuid) -> Result<bool, ApiError> {
    Ok(location(state, task_id).await? == ExecutionLocation::Cloud)
}

/// Where the session runs: this computer, Cloud, or a remote host.
async fn session(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
) -> Result<Json<SessionLocationResponse>, ApiError> {
    Ok(Json(SessionLocationResponse {
        location: location(&state, task_id).await?,
    }))
}

/// Opening the screen wakes the session's machine, so the address handed out
/// is one that answers.
async fn screen(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
) -> Result<Json<CloudScreenResponse>, ApiError> {
    if !in_cloud(&state, task_id).await? {
        return Err(ApiError::BadRequest(
            "This session does not run in Cloud".into(),
        ));
    }
    let open = async {
        let instance = cloud::CloudClient::connect()
            .await?
            .instance(&task_id.to_string())
            .await?;
        cloud::screen_url(&instance)
    };
    let url = open
        .await
        .map_err(|e: anyhow::Error| ApiError::BadRequest(e.to_string()))?;
    Ok(Json(CloudScreenResponse { url }))
}

/// The address of the machine a cloud session last ran on.
async fn session_endpoint(state: &AppState, task_id: Uuid) -> Result<String, ApiError> {
    let endpoint: Option<Option<String>> = sqlx::query_scalar(
        "SELECT endpoint FROM session_execution_locations WHERE task_id = ? AND location = 'cloud'",
    )
    .bind(task_id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    endpoint
        .flatten()
        .ok_or_else(|| ApiError::BadRequest("This session has no cloud machine yet".into()))
}

/// Whether the session's machine has its agents signed in, and how a sign-in
/// in progress is going. Asking does not wake a sleeping machine.
async fn agent_sign_in_status(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let endpoint = session_endpoint(&state, task_id).await?;
    let answer = async {
        cloud::CloudClient::connect()
            .await?
            .json::<Value>(&endpoint, reqwest::Method::GET, "/rpc/agent-sign-in", None)
            .await
    };
    Ok(Json(answer.await.map_err(|e: anyhow::Error| {
        ApiError::BadRequest(e.to_string())
    })?))
}

/// Starts, answers or stops a sign-in on the session's machine. Starting one
/// wakes the machine first; the others reach the machine the sign-in runs on.
async fn agent_sign_in_action(
    State(state): State<AppState>,
    Path((task_id, agent, action)): Path<(Uuid, String, String)>,
    body: Option<Json<SignInAction>>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(agent.as_str(), "claude" | "codex") {
        return Err(ApiError::BadRequest(format!("Unknown agent: {agent}")));
    }
    let body = match action.as_str() {
        "start" | "cancel" => json!({}),
        "code" => json!({ "code": body.and_then(|b| b.0.code).unwrap_or_default() }),
        other => return Err(ApiError::BadRequest(format!("Unknown action: {other}"))),
    };
    if !in_cloud(&state, task_id).await? {
        return Err(ApiError::BadRequest(
            "This session does not run in Cloud".into(),
        ));
    }
    let path = format!("/rpc/agent-sign-in/{agent}/{action}");
    let answer = async {
        let client = cloud::CloudClient::connect().await?;
        let endpoint = if action == "start" {
            client.instance(&task_id.to_string()).await?.endpoint
        } else {
            session_endpoint(&state, task_id)
                .await
                .map_err(|e| anyhow::anyhow!(e.to_string()))?
        };
        client
            .json::<Value>(&endpoint, reqwest::Method::POST, &path, Some(body))
            .await
    };
    Ok(Json(answer.await.map_err(|e: anyhow::Error| {
        ApiError::BadRequest(e.to_string())
    })?))
}

fn repository_path(state: &AppState, id: Uuid) -> std::path::PathBuf {
    // Per-server DB parent keeps local stand-ins and real instances isolated.
    state.runtime().cloud_repository_root().join(id.to_string())
}

/// Starts a turn from the state the session's computer pushed: the checkout
/// becomes exactly that state before the agent runs.
async fn start(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<Start>,
) -> Result<Json<CloudStartResponse>, ApiError> {
    let executor_profile_id: executors::ExecutorProfileId =
        super::wire::request(body.executor_profile_id)?;
    if !executor_profile_id.executor.runs_in_cloud() {
        return Err(ApiError::BadRequest(format!(
            "{} cannot run in Cloud",
            executor_profile_id.executor
        )));
    }
    let path = repository_path(&state, id);
    if !path.join(".git").exists() {
        return Err(ApiError::BadRequest(
            "Push the session's state first".into(),
        ));
    }
    let Some((session, turn)) = cloud::transport::refs::parse_snapshot(&body.snapshot)
        .filter(|(session, _)| *session == id)
    else {
        return Err(ApiError::BadRequest(
            "The snapshot belongs to another session".into(),
        ));
    };
    let restore = async {
        let snapshot = cloud::git(
            &path,
            &[
                "rev-parse",
                "--verify",
                &format!("{}^{{commit}}", body.snapshot),
            ],
        )
        .await?;
        let namespace = cloud::transport::refs::snapshot_nested(session, turn);
        let states = cloud::checkout::listed(&path, &snapshot, &namespace).await?;
        cloud::checkout::restore(&path, &states, &namespace).await?;
        // The diff shown while a turn runs compares against where the
        // session's first turn here started.
        let base = cloud::git_output(
            &path,
            &["rev-parse", "--verify", "-q", "refs/heads/cloud-base"],
            &[],
        )
        .await?;
        if !base.status.success() {
            let head = cloud::git(&path, &["rev-parse", "HEAD"]).await?;
            cloud::git(&path, &["update-ref", "refs/heads/cloud-base", &head]).await?;
        }
        anyhow::Ok(())
    };
    restore
        .await
        .map_err(|e| ApiError::BadRequest(format!("Could not restore the session's state: {e}")))?;
    let result = TaskService::new(state.runtime())
        .start_execution_session(StartExecutionSessionParams {
            prompt: Some(body.prompt),
            workspace_path: path,
            executor_profile_id: Some(executor_profile_id),
            resume_session_id: body.resume_session_id,
            force_new_attempt: None,
            task_id: None,
            create_task_id: None,
            image_ids: None,
            use_worktree: Some(false),
            target_branch: None,
            selected_skill_ids: vec![],
            context_refs: vec![],
            execution_location: None,
        })
        .await?;
    Ok(Json(CloudStartResponse {
        run_id: result.task_run.id.into(),
    }))
}

async fn snapshot(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(query): Query<LogCursor>,
) -> Result<Json<CloudSnapshotResponse>, ApiError> {
    let run = db::models::TaskRun::get(state.pool(), id).await?;
    let (logs, log_cursor, caught_up) = state
        .runtime()
        .cloud_log_page(id, query.cursor)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let approvals = state
        .runtime()
        .approvals()
        .pending()
        .await?
        .into_iter()
        .filter(|p| p.task_run_id == id)
        .collect::<Vec<_>>();
    // A terminal status precedes auto-commit. Wait for the worker to leave its
    // registry before advertising a result that is ready to download.
    let settled = !state.runtime().cloud_run_active(id).await;
    Ok(Json(CloudSnapshotResponse {
        logs,
        log_cursor,
        status: super::wire::response(run.status)?,
        settled: settled && caught_up,
        approvals: super::wire::response(approvals)?,
    }))
}

/// Records the state a finished turn left the checkout in, under the
/// session's result ref, for the session's computer to fetch.
async fn result(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<CloudResultResponse>, ApiError> {
    let run = db::models::TaskRun::get(state.pool(), id).await?;
    if state.runtime().cloud_run_active(id).await {
        return Err(ApiError::BadRequest("The turn is still running".into()));
    }
    let path = run
        .workspace_path
        .ok_or_else(|| ApiError::BadRequest("Missing run workspace".into()))?;
    let path = std::path::PathBuf::from(path);
    let session: Uuid = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.parse().ok())
        .ok_or_else(|| ApiError::BadRequest("This run is not a cloud session's".into()))?;
    let reference = cloud::transport::refs::result(session, id);
    let nested = cloud::transport::refs::result_nested(session, id);
    let record = async {
        let states = cloud::checkout::capture(&path).await?;
        cloud::checkout::gather(&path, &states, &nested).await?;
        cloud::git(&path, &["update-ref", &reference, &states[0].commit]).await?;
        anyhow::Ok(states)
    };
    let states = record
        .await
        .map_err(|e| ApiError::BadRequest(format!("Could not record the turn's result: {e}")))?;
    Ok(Json(CloudResultResponse {
        reference,
        commit: states[0].commit.clone(),
        nested,
        states: super::wire::response(states)?,
    }))
}

/// The session's cloud result that waits for a choice: the session's files
/// changed while the turn ran, so the result was kept aside.
async fn waiting_result(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
) -> Result<Json<Option<CloudTurnRecord>>, ApiError> {
    Ok(Json(super::wire::response(
        db::models::CloudTurn::waiting(state.pool(), task_id).await?,
    )?))
}

/// Carries out the choice made about the session's waiting cloud result.
async fn resolve(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
    Json(body): Json<Resolution>,
) -> Result<Json<CloudResolution>, ApiError> {
    use local_runtime::ContainerError;
    let waiting = db::models::CloudTurn::waiting(state.pool(), task_id).await?;
    if waiting.map(|turn| turn.task_run_id) != Some(body.task_run_id) {
        return Err(ApiError::BadRequest(
            "The cloud result was already dealt with".into(),
        ));
    }
    match state
        .runtime()
        .resolve_cloud_result(body.task_run_id, super::wire::request(body.choice)?)
        .await
    {
        Ok(resolution) => Ok(Json(super::wire::response(resolution)?)),
        Err(ContainerError::BadRequest(message)) => Err(ApiError::BadRequest(message.into())),
        Err(ContainerError::Sqlx(error)) => Err(error.into()),
        Err(error) => Err(ApiError::BadRequest(format!(
            "Could not apply the choice: {error}"
        ))),
    }
}

/// Moves the session to run its next turn on this computer or in Cloud.
async fn move_session(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
    Json(body): Json<Move>,
) -> Result<Json<SessionLocationResponse>, ApiError> {
    let location = body
        .location
        .parse::<ExecutionLocation>()
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    TaskService::new(state.runtime())
        .move_session(task_id, location)
        .await?;
    Ok(Json(SessionLocationResponse { location }))
}

/// On a cloud machine: the agent's record of the session's conversation, for
/// the session's computer to continue it there.
async fn export_agent_session(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
    Query(query): Query<AgentSessionQuery>,
) -> Result<Json<AgentSessionFile>, ApiError> {
    let cwd = repository_path(&state, task_id);
    let agent = super::wire::request(query.agent)?;
    tokio::task::spawn_blocking(move || {
        executors::session_files::export(
            &executors::session_files::Homes::of_this_machine(),
            agent,
            &query.id,
            &cwd,
        )
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| ApiError::BadRequest(e.to_string()))
    .and_then(super::wire::response)
    .map(Json)
}

/// On a cloud machine: takes the agent's record of a conversation that ran
/// on the session's computer, so the next turn here continues it.
async fn import_agent_session(
    State(state): State<AppState>,
    Path(task_id): Path<Uuid>,
    Json(file): Json<AgentSessionFile>,
) -> Result<Json<EmptyResponse>, ApiError> {
    let file: executors::session_files::SessionFile = super::wire::request(file)?;
    let cwd = repository_path(&state, task_id);
    if !cwd.join(".git").exists() {
        return Err(ApiError::BadRequest(
            "Push the session's state first".into(),
        ));
    }
    tokio::task::spawn_blocking(move || {
        executors::session_files::import(
            &executors::session_files::Homes::of_this_machine(),
            &file,
            &cwd,
        )
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    Ok(Json(EmptyResponse {}))
}

async fn diff(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<CloudDiffResponse>, ApiError> {
    let run = db::models::TaskRun::get(state.pool(), id).await?;
    let path = run
        .workspace_path
        .ok_or_else(|| ApiError::BadRequest("Missing run workspace".into()))?;
    let git = state.runtime().git().clone();
    let diffs = tokio::task::spawn_blocking(move || -> Result<_, git::GitServiceError> {
        let path = std::path::Path::new(&path);
        let base = git.get_base_commit(path, "cloud-base", "cloud-base")?;
        git.get_diffs(
            git::DiffTarget::Worktree {
                worktree_path: path,
                base_commit: base,
            },
            None,
        )
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let mut values = serde_json::Map::new();
    for diff in diffs {
        if let Some(key) = diff.path_key() {
            values.insert(key.to_string(), json!({"type": "DIFF", "content": diff}));
        }
    }
    Ok(Json(CloudDiffResponse {
        entry: json!({"type": "json_patch", "payload": [{"op": "add", "path": "/diffs", "value": values}]}),
        settled: !state.runtime().cloud_run_active(id).await,
    }))
}
