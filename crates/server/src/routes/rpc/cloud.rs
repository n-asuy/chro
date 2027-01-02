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
use local_runtime::cloud::{self, CloudClient, Instance};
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
use server_contract::{
    CloudVmResizeRequest, CloudVmRevisionRequest, CloudVmSessionActivity as Activity,
    CloudVmSessionSummary, CloudVmState, CloudVmView,
};
use server_contract::{ExecutionLocation, SessionLocationResponse};
use uuid::Uuid;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/cloud/sessions/:task_id/agent-sign-in/:agent/:action",
            post(agent_sign_in_action),
        )
        .route(
            "/cloud/sessions/:task_id/waiting-result/resolution",
            post(resolve),
        )
        .route("/cloud/sessions/:task_id/location", post(move_session))
        .route("/cloud/vm/wake", post(vm_wake))
        .route("/cloud/vm/sleep", post(vm_sleep))
        .route("/cloud/vm/resize", post(vm_resize))
        .route("/cloud/vm/reset", post(vm_reset))
        .route(
            "/cloud/vm/agent-sign-in/:agent/:action",
            post(vm_agent_sign_in_action),
        )
        .route_layer(axum::middleware::from_fn(desktop_only))
        .route("/cloud/vm", get(vm))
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
        .route("/cloud/runs/:id/snapshot", get(snapshot))
        .route("/cloud/runs/:id/result", post(result))
        .route(
            "/cloud/sessions/:task_id/waiting-result",
            get(waiting_result),
        )
        .route(
            "/cloud/sessions/:task_id/agent-session",
            get(export_agent_session).put(import_agent_session),
        )
        .route("/cloud/runs/:id/diff", get(diff))
}

/// Guard these routes before path and body extraction, including malformed requests.
pub(super) async fn desktop_only(
    device: DeviceCaller,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, axum::http::StatusCode> {
    if device.is_some() {
        return Err(axum::http::StatusCode::FORBIDDEN);
    }
    Ok(next.run(request).await)
}

fn cloud_error(error: anyhow::Error) -> ApiError {
    ApiError::BadRequest(error.to_string())
}

async fn vm_sessions(state: &AppState) -> Result<Vec<CloudVmSessionSummary>, ApiError> {
    // Read the same latest outcome as CloudTurn::waiting in the same SQLite
    // snapshot as the run statuses. Never load the potentially large snapshots.
    let rows = sqlx::query_as::<_, (Uuid, Uuid, String, String, bool, Option<String>)>(
        "SELECT t.id, p.id, p.name, t.title,
                EXISTS(SELECT 1 FROM task_runs r WHERE r.task_id = t.id
                       AND r.status IN ('pending', 'running')),
                (SELECT outcome FROM cloud_turns c WHERE c.task_id = t.id
                 ORDER BY c.created_at DESC LIMIT 1)
         FROM session_execution_locations l
         JOIN task_records t ON t.id = l.task_id
         JOIN project_records p ON p.id = t.project_id
         WHERE l.location = 'cloud' ORDER BY p.name, t.title, t.id",
    )
    .fetch_all(state.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(task, project, project_name, title, running, outcome)| {
            let activity = match outcome.as_deref() {
                Some("diverged") => Activity::WaitingResult,
                Some("running") => Activity::Running,
                _ if running => Activity::Running,
                _ => Activity::Idle,
            };
            CloudVmSessionSummary {
                task_id: task.into(),
                project_id: project.into(),
                project_name,
                title,
                activity,
            }
        })
        .collect())
}

async fn vm_view(
    state: &AppState,
    client: &CloudClient,
    instance: Option<Instance>,
) -> Result<CloudVmView, ApiError> {
    let mut view = CloudVmView {
        signed_in: true,
        ..Default::default()
    };
    if let Some(vm) = instance {
        view.instance_id = Some(vm.id);
        view.state = super::wire::request(vm.state)?;
        view.size = super::wire::request(vm.size)?;
        view.desired_size = super::wire::request(vm.desired_size)?;
        view.revision = vm.revision;
        view.monthly_usage = vm.monthly_usage.unwrap_or_default();
        view.failure_reason = vm.failure_reason;
        if view.state == CloudVmState::Ready {
            let status = client
                .json::<Value>(
                    &vm.endpoint,
                    reqwest::Method::GET,
                    "/rpc/agent-sign-in",
                    None,
                )
                .await;
            view.agents = status
                .ok()
                .and_then(|mut v| match v.get_mut("agents")?.take() {
                    Value::Array(agents) => Some(agents),
                    _ => None,
                });
        }
    }
    // Read local activity last, after any slow guest status request.
    view.sessions = vm_sessions(state).await?;
    view.block_reason = block_reason(&view).map(str::to_owned);
    view.can_sleep = view.block_reason.is_none() && view.state == CloudVmState::Ready;
    view.can_reset = view.block_reason.is_none()
        && matches!(
            view.state,
            CloudVmState::Ready | CloudVmState::Sleeping | CloudVmState::Failed
        );
    Ok(view)
}

fn block_reason(view: &CloudVmView) -> Option<&'static str> {
    if view
        .sessions
        .iter()
        .any(|s| s.activity == Activity::WaitingResult)
    {
        return Some("A Cloud result is waiting for a decision");
    }
    if view
        .sessions
        .iter()
        .any(|s| s.activity == Activity::Running)
    {
        return Some("A Cloud turn is running");
    }
    if view.state == CloudVmState::Ready {
        let Some(agents) = &view.agents else {
            return Some("Could not verify agent sign-ins");
        };
        for agent in agents {
            if !agent.is_object() {
                return Some("Could not verify agent sign-ins");
            }
            if let Some(flow) = agent.get("flow").filter(|flow| !flow.is_null()) {
                match flow["phase"].as_str() {
                    Some("signed_in" | "failed" | "cancelled") => {}
                    Some("starting" | "waiting" | "verifying") => {
                        return Some("An agent sign-in is in progress")
                    }
                    _ => return Some("Could not verify agent sign-ins"),
                }
            }
        }
    }
    None
}

/// Credential lookup is local. A failed ledger read must still surface as
/// an error, distinct from a missing local sign-in or an empty account.
struct VmClient(CloudClient);

#[axum::async_trait]
impl axum::extract::FromRequestParts<AppState> for VmClient {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(client) = parts.extensions.get::<CloudClient>() {
            return Ok(Self(client.clone()));
        }
        CloudClient::connect().await.map(Self).map_err(cloud_error)
    }
}

async fn vm(
    State(state): State<AppState>,
    client: Option<VmClient>,
) -> Result<Json<CloudVmView>, ApiError> {
    let Some(VmClient(client)) = client else {
        return Ok(Json(CloudVmView {
            sessions: vm_sessions(&state).await?,
            ..Default::default()
        }));
    };
    let instance = client.vm_summary().await.map_err(cloud_error)?;
    vm_view(&state, &client, instance).await.map(Json)
}

enum VmAction {
    Wake,
    Sleep(u64),
    Resize(CloudVmResizeRequest),
    Reset(u64),
}

async fn current_vm(client: &CloudClient) -> Result<Instance, ApiError> {
    client
        .vm_summary()
        .await
        .map_err(cloud_error)?
        .ok_or(ApiError::NotFound)
}

async fn manage(
    state: &AppState,
    client: &CloudClient,
    action: VmAction,
) -> Result<Json<CloudVmView>, ApiError> {
    let vm = current_vm(client).await?;
    let id = vm.id.clone();
    let revision = match action {
        VmAction::Wake => None,
        VmAction::Resize(body) => Some(body.revision),
        VmAction::Sleep(rev) | VmAction::Reset(rev) => Some(rev),
    };
    if revision.is_some_and(|rev| rev != vm.revision) {
        return Err(ApiError::BadRequest(
            "Cloud VM changed. Refresh before confirming again.".into(),
        ));
    }
    let updated = match action {
        VmAction::Wake => client.wake_vm(&id).await,
        VmAction::Resize(body) => {
            client
                .resize_vm(&id, body.size.as_str(), body.revision)
                .await
        }
        VmAction::Sleep(revision) | VmAction::Reset(revision) => {
            let view = vm_view(state, client, Some(vm)).await?;
            if let Some(reason) = view.block_reason {
                return Err(ApiError::BadRequest(reason));
            }
            if matches!(action, VmAction::Reset(_)) {
                if !view.can_reset {
                    return Err(ApiError::BadRequest(
                        "Cloud VM cannot be reset in its current state".into(),
                    ));
                }
                client.reset_vm(&id, revision).await.map_err(cloud_error)?;
                sqlx::query(
                    "UPDATE session_execution_locations
                     SET instance_id = NULL, endpoint = NULL WHERE location = 'cloud'",
                )
                .execute(state.pool())
                .await?;
                return Ok(Json(CloudVmView {
                    signed_in: true,
                    sessions: view.sessions,
                    monthly_usage: view.monthly_usage,
                    ..Default::default()
                }));
            }
            if view.state == CloudVmState::Sleeping {
                return Ok(Json(view));
            }
            if !view.can_sleep {
                return Err(ApiError::BadRequest(
                    "Cloud VM cannot sleep in its current state".into(),
                ));
            }
            client.sleep_vm(&id, revision).await
        }
    }
    .map_err(cloud_error)?;
    vm_view(state, client, Some(updated)).await.map(Json)
}

async fn vm_wake(
    VmClient(client): VmClient,
    State(state): State<AppState>,
) -> Result<Json<CloudVmView>, ApiError> {
    manage(&state, &client, VmAction::Wake).await
}

async fn vm_sleep(
    VmClient(client): VmClient,
    State(state): State<AppState>,
    Json(body): Json<CloudVmRevisionRequest>,
) -> Result<Json<CloudVmView>, ApiError> {
    manage(&state, &client, VmAction::Sleep(body.revision)).await
}

async fn vm_resize(
    VmClient(client): VmClient,
    State(state): State<AppState>,
    Json(body): Json<CloudVmResizeRequest>,
) -> Result<Json<CloudVmView>, ApiError> {
    manage(&state, &client, VmAction::Resize(body)).await
}

async fn vm_reset(
    VmClient(client): VmClient,
    State(state): State<AppState>,
    Json(body): Json<CloudVmRevisionRequest>,
) -> Result<Json<CloudVmView>, ApiError> {
    manage(&state, &client, VmAction::Reset(body.revision)).await
}

async fn vm_agent_sign_in_action(
    VmClient(client): VmClient,
    Path((agent, action)): Path<(String, String)>,
    body: Option<Json<SignInAction>>,
) -> Result<Json<Value>, ApiError> {
    let body = sign_in_body(&agent, &action, body)?;
    let vm = current_vm(&client).await?;
    let vm = if action == "start" {
        client.wake_for_sign_in(vm).await.map_err(cloud_error)?
    } else if vm.state == "ready" {
        vm
    } else {
        return Err(ApiError::BadRequest("Cloud VM is not running".into()));
    };
    let path = format!("/rpc/agent-sign-in/{agent}/{action}");
    client
        .json(&vm.endpoint, reqwest::Method::POST, &path, Some(body))
        .await
        .map(Json)
        .map_err(cloud_error)
}

fn sign_in_body(
    agent: &str,
    action: &str,
    body: Option<Json<SignInAction>>,
) -> Result<Value, ApiError> {
    if !matches!(agent, "claude" | "codex") {
        return Err(ApiError::BadRequest(format!("Unknown agent: {agent}")));
    }
    let body = match action {
        "start" | "cancel" => json!({}),
        "code" => json!({ "code": body.and_then(|b| b.0.code).unwrap_or_default() }),
        other => return Err(ApiError::BadRequest(format!("Unknown action: {other}"))),
    };
    Ok(body)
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
            .session(&endpoint, task_id)
            .json::<Value>(reqwest::Method::GET, "/rpc/agent-sign-in", None)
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
    let body = sign_in_body(&agent, &action, body)?;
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
            .session(&endpoint, task_id)
            .json::<Value>(reqwest::Method::POST, &path, Some(body))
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

/// The gateway knows the owner's session bindings. Only the guest knows
/// which checkout a run ID actually refers to.
async fn session_run(
    state: &AppState,
    id: Uuid,
    headers: &axum::http::HeaderMap,
) -> Result<(db::models::TaskRun, Uuid), ApiError> {
    let session = headers
        .get("X-Chro-Session-Id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Uuid>().ok())
        .ok_or(ApiError::NotFound)?;
    let run = db::models::TaskRun::get(state.pool(), id).await?;
    if run.workspace_path.as_deref().map(std::path::Path::new)
        != Some(&repository_path(state, session))
    {
        return Err(ApiError::NotFound);
    }
    Ok((run, session))
}

async fn snapshot(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Query(query): Query<LogCursor>,
) -> Result<Json<CloudSnapshotResponse>, ApiError> {
    let (run, _) = session_run(&state, id, &headers).await?;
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
    headers: axum::http::HeaderMap,
) -> Result<Json<CloudResultResponse>, ApiError> {
    let (_, session) = session_run(&state, id, &headers).await?;
    if state.runtime().cloud_run_active(id).await {
        return Err(ApiError::BadRequest("The turn is still running".into()));
    }
    let path = repository_path(&state, session);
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
    headers: axum::http::HeaderMap,
) -> Result<Json<CloudDiffResponse>, ApiError> {
    let (_, session) = session_run(&state, id, &headers).await?;
    let path = repository_path(&state, session);
    let git = state.runtime().git().clone();
    let diffs = tokio::task::spawn_blocking(move || -> Result<_, git::GitServiceError> {
        let path = path.as_path();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{operator::DeviceAdmission, test_support};
    use axum::{
        body::{Body, Bytes},
        http::{Method, Request, StatusCode, Uri},
        Extension,
    };
    use db::models::{CloudTurn, CloudTurnOutcome, TaskRun};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    #[tokio::test]
    async fn run_rpc_checks_the_bound_session_against_the_checkout() {
        let app = test_support::app().await;
        let project = app.project("cloud").await;
        let task = app.task(&project, "guest run").await;
        let session = Uuid::new_v4();
        let mut run = TaskRun::new_local(task.id, None);
        // Startup housekeeping clears workspace paths that do not exist.
        let checkout = repository_path(&app.state, session);
        std::fs::create_dir_all(&checkout).unwrap();
        run.workspace_path = Some(checkout.to_string_lossy().into_owned());
        run.insert(app.pool()).await.unwrap();
        let routes = crate::routes::protected_routes().with_state(app.state);
        for (method, action) in [
            (Method::GET, "snapshot"),
            (Method::GET, "diff"),
            (Method::POST, "result"),
        ] {
            for selected in [None, Some(Uuid::new_v4()), Some(session)] {
                if selected == Some(session) && action != "snapshot" {
                    continue;
                }
                let mut request = Request::builder()
                    .method(method.clone())
                    .uri(format!("/rpc/cloud/runs/{}/{action}", run.id));
                if let Some(value) = selected {
                    request = request.header("X-Chro-Session-Id", value.to_string());
                }
                let reply = routes
                    .clone()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    reply.status(),
                    if selected == Some(session) {
                        StatusCode::OK
                    } else {
                        StatusCode::NOT_FOUND
                    }
                );
            }
        }
    }

    #[tokio::test]
    async fn paired_devices_cannot_change_cloud_state_even_with_an_empty_body() {
        let app = test_support::app().await;
        let routes = crate::routes::protected_routes().with_state(app.state);
        for path in [
            "cloud/sessions/id/location",
            "cloud/sessions/id/waiting-result/resolution",
            "cloud/sessions/id/agent-sign-in/claude/code",
            "cloud/vm/wake",
            "cloud/vm/sleep",
            "cloud/vm/resize",
            "cloud/vm/reset",
            "cloud/vm/agent-sign-in/codex/start",
            "cloud/vm/agent-sign-in/claude/code",
            "cloud/vm/agent-sign-in/codex/cancel",
            "agent-sign-in/codex/start",
            "agent-sign-in/claude/code",
            "agent-sign-in/codex/cancel",
        ] {
            let request = Request::post(format!("/rpc/{path}"))
                .extension(DeviceAdmission {
                    device_id: Uuid::new_v4(),
                })
                .body(Body::empty())
                .unwrap();
            let response = routes.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        }
    }

    #[derive(Default)]
    struct Ledger {
        ready: bool,
        signing_in: bool,
        calls: Vec<(String, Value)>,
    }

    async fn mock(
        app: &test_support::TestApp,
    ) -> (Router, Arc<Mutex<Ledger>>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let client = CloudClient::from_credentials(
            cloud::CloudSettings {
                control_plane_url: base.clone(),
                audience: "test".into(),
                transfer_url: base.clone(),
            },
            "test-token".into(),
        )
        .unwrap();
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let shared = ledger.clone();
        let mock = Router::new().fallback(move |method: Method, uri: Uri, bytes: Bytes| {
            let ledger = shared.clone();
            let endpoint = base.clone();
            async move {
                let mut ledger = ledger.lock().unwrap();
                let path = format!("{method} {uri}");
                ledger.calls.push((
                    path.clone(),
                    if bytes.is_empty() {
                        Value::Null
                    } else {
                        serde_json::from_slice(&bytes).unwrap()
                    },
                ));
                let sleeping = json!({"id":"vm","state":"sleeping","endpoint":null,"revision":7});
                let ready = json!({"id":"vm","state":"ready","endpoint":endpoint,"revision":7});
                Json(match path.as_str() {
                    "GET /v1/instances" => {
                        json!({"instance":if ledger.ready {ready} else {sleeping}})
                    }
                    "GET /rpc/agent-sign-in" if ledger.signing_in => {
                        json!({"agents":[{"agent":"codex","flow":{"phase":"waiting"}}]})
                    }
                    "GET /rpc/agent-sign-in" => json!({"agents":[]}),
                    "POST /v1/instances/vm/wake" => {
                        ledger.ready = true;
                        ready
                    }
                    "POST /v1/instances/vm/sleep" => {
                        ledger.ready = false;
                        sleeping
                    }
                    "POST /v1/instances/vm/resize" => {
                        json!({"id":"vm","state":"resizing","desired_size":"large"})
                    }
                    "DELETE /v1/instances/vm" | "GET /health" => json!({}),
                    "POST /rpc/agent-sign-in/claude/start" => json!({"flow":{"phase":"starting"}}),
                    _ => panic!("unexpected request {path}"),
                })
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let routes = crate::routes::protected_routes()
            .with_state(app.state.clone())
            .layer(Extension(client));
        (routes, ledger, server)
    }

    async fn rpc(routes: &Router, suffix: &str, body: Value, expected: StatusCode) -> Value {
        let path = format!("/rpc/cloud/vm{suffix}");
        let request = if suffix.is_empty() {
            Request::get(&path)
        } else {
            Request::post(&path)
        };
        let response = routes
            .clone()
            .oneshot(
                request
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(
            status,
            expected,
            "{path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    #[tokio::test]
    async fn vm_reads_are_passive_and_reset_only_forgets_cloud_endpoints() {
        let app = test_support::app().await;
        let project = app.project("project").await;
        let task = app.task(&project, "cloud").await;
        let local = app.task(&project, "local").await;
        SessionLocation::set(app.pool(), task.id, ExecutionLocation::Cloud)
            .await
            .unwrap();
        SessionLocation::set(app.pool(), local.id, ExecutionLocation::Computer)
            .await
            .unwrap();
        sqlx::query("UPDATE session_execution_locations SET instance_id = 'old', endpoint = 'old'")
            .execute(app.pool())
            .await
            .unwrap();
        let (routes, ledger, server) = mock(&app).await;
        let view = rpc(&routes, "", Value::Null, StatusCode::OK).await;
        assert_eq!(view["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(view["sessions"][0]["title"], "cloud");
        assert_eq!(view["sessions"][0]["project_name"], project.name);
        assert_eq!(view["state"], "sleeping");
        assert_eq!(view["can_reset"], true);
        assert!(view["agents"].is_null());
        assert_eq!(ledger.lock().unwrap().calls.len(), 1);
        let revision = json!({"revision":7});
        rpc(
            &routes,
            "/reset",
            json!({"revision":6}),
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert_eq!(ledger.lock().unwrap().calls.len(), 2);
        let view = rpc(&routes, "/reset", revision, StatusCode::OK).await;
        assert_eq!(view["state"], "none");
        assert_eq!(
            ledger.lock().unwrap().calls.last().unwrap(),
            &(
                "DELETE /v1/instances/vm".into(),
                json!({"scope":"instance","revision":7})
            )
        );
        let rows: Vec<(String,Option<String>,Option<String>)> = sqlx::query_as("SELECT location,instance_id,endpoint FROM session_execution_locations ORDER BY location").fetch_all(app.pool()).await.unwrap();
        assert_eq!(
            rows,
            [
                ("cloud".into(), None, None),
                ("computer".into(), Some("old".into()), Some("old".into()))
            ]
        );
        server.abort();
    }

    #[tokio::test]
    async fn running_turn_pending_result_and_sign_in_each_block_both_actions() {
        let app = test_support::app().await;
        let project = app.project("work").await;
        let task = app.task(&project, "other session").await;
        SessionLocation::set(app.pool(), task.id, ExecutionLocation::Cloud)
            .await
            .unwrap();
        let run = TaskRun::new_local(task.id, None);
        run.insert(app.pool()).await.unwrap();
        let (routes, ledger, server) = mock(&app).await;
        ledger.lock().unwrap().ready = true;
        for activity in ["running", "waiting_result", "idle"] {
            if activity == "waiting_result" {
                sqlx::query("UPDATE task_runs SET status = 'completed' WHERE id = ?")
                    .bind(run.id)
                    .execute(app.pool())
                    .await
                    .unwrap();
                CloudTurn::start(app.pool(), run.id, task.id, "[]")
                    .await
                    .unwrap();
                CloudTurn::finish(app.pool(), run.id, Some("[]"), CloudTurnOutcome::Diverged)
                    .await
                    .unwrap();
            } else if activity == "idle" {
                CloudTurn::finish(app.pool(), run.id, None, CloudTurnOutcome::Kept)
                    .await
                    .unwrap();
                ledger.lock().unwrap().signing_in = true;
            }
            let view = rpc(&routes, "", Value::Null, StatusCode::OK).await;
            assert_eq!(view["sessions"][0]["activity"], activity);
            assert_eq!(view["can_sleep"], false);
            assert_eq!(view["can_reset"], false);
            assert!(view["block_reason"].is_string());
            for path in ["/sleep", "/reset"] {
                rpc(
                    &routes,
                    path,
                    json!({"revision":7}),
                    StatusCode::BAD_REQUEST,
                )
                .await;
            }
        }
        assert!(ledger
            .lock()
            .unwrap()
            .calls
            .iter()
            .all(|(path, _)| path.starts_with("GET ")));
        server.abort();
    }

    #[tokio::test]
    async fn vm_actions_use_management_identity_without_a_session() {
        let app = test_support::app().await;
        let (routes, ledger, server) = mock(&app).await;
        let view = rpc(&routes, "/wake", json!({}), StatusCode::OK).await;
        assert_eq!(view["can_sleep"], true);
        let view = rpc(
            &routes,
            "/resize",
            json!({"size":"large","revision":7}),
            StatusCode::OK,
        )
        .await;
        assert_eq!(view["desired_size"], "large");
        let view = rpc(&routes, "/sleep", json!({"revision":7}), StatusCode::OK).await;
        assert_eq!(view["state"], "sleeping");
        let flow = rpc(
            &routes,
            "/agent-sign-in/claude/start",
            json!({}),
            StatusCode::OK,
        )
        .await;
        assert_eq!(flow["flow"]["phase"], "starting");
        let calls = &ledger.lock().unwrap().calls;
        assert!(calls.contains(&(
            "POST /v1/instances/vm/sleep".into(),
            json!({"revision":7,"scope":"instance"})
        )));
        assert!(calls.contains(&(
            "POST /v1/instances/vm/resize".into(),
            json!({"revision":7,"size":"large"})
        )));
        assert!(calls.contains(&("GET /health".into(), Value::Null)));
        server.abort();
    }
}
