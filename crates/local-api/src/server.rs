//! The axum router, the surface trait the GUI implements, and the bind +
//! discovery-file flow.

use std::path::{Path as FilePath, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What the GUI exposes to the API. Implemented by the app over its live
/// `WorkspaceState`. The transport boundary is deliberately concrete: adding
/// or changing a visible field now requires both producer and consumer code to
/// compile against the same DTO instead of silently accepting arbitrary JSON.
pub trait LocalApiSurface: Send + Sync + 'static {
    fn layout_views(&self) -> LayoutViewsResponse;
    fn worktree_status(&self) -> WorktreeStatusResponse;
    fn diff_summary(&self) -> DiffSummaryResponse;
    fn providers(&self) -> ProvidersResponse;
    fn backend(&self) -> BackendResponse;
    fn sessions(&self) -> SessionsResponse;
    fn set_tab_title(&self, tab: Uuid, title: String) -> bool;
    /// Open a `chro://` link target in this window, then show a right-dock
    /// panel (`files`, `search` or `git`) when one is named. Returns the
    /// ticket whose outcome [`Self::command_outcome`] reports.
    fn open(&self, link: &str, panel: Option<&str>) -> Result<u64, CommandRefusal>;
    /// Run a window action by its command line name.
    fn run_action(&self, name: &str) -> Result<u64, CommandRefusal>;
    /// The outcome of a command, once; `None` while it is pending.
    fn command_outcome(&self, ticket: u64) -> Option<Result<(), CommandRefusal>>;
    /// Stop keeping the outcome of a command its caller gave up on.
    fn forget_command(&self, ticket: u64);
    /// The window's accessibility tree as nested nodes; `null` before the
    /// window's first frame.
    fn accessibility_tree(&self) -> serde_json::Value;

    /// Projects currently owned by this UI instance. This is discovery
    /// metadata only; authoritative project data remains in the backend.
    fn discovery_project_ids(&self) -> Vec<Uuid> {
        Vec::new()
    }
}

const DISCOVERY_VERSION: u32 = 3;
const DISCOVERY_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveryTarget {
    pub window_id: Option<Uuid>,
    #[serde(default)]
    pub project_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoverySelector {
    pub instance_id: Option<Uuid>,
    pub window_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LayoutViewsResponse {
    pub focused_pane_id: Option<Uuid>,
    #[serde(default)]
    pub panes: Vec<LayoutPaneResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LayoutPaneResponse {
    pub id: Uuid,
    pub active_tab_id: Option<Uuid>,
    #[serde(default)]
    pub tabs: Vec<LayoutTabResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LayoutTabResponse {
    pub id: Uuid,
    pub title: String,
    pub kind: LayoutTabKindResponse,
}

/// Wire-compatible mirror of every native center-pane surface. Recovery keeps
/// its payload open-ended by design because it represents data created by a
/// newer app version; every known surface remains fully typed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum LayoutTabKindResponse {
    Overview,
    Session {
        #[serde(default)]
        task_id: Option<server_contract::TaskId>,
        #[serde(default)]
        run_id: Option<server_contract::RunId>,
    },
    File {
        path: String,
        #[serde(default)]
        task_run_id: Option<server_contract::RunId>,
    },
    Diff {
        run_id: server_contract::RunId,
    },
    ProjectDiff {
        project_id: server_contract::ProjectId,
    },
    Browser {
        #[serde(default)]
        browser_id: Option<Uuid>,
        #[serde(default)]
        url: Option<String>,
    },
    CdpBrowser {
        #[serde(default)]
        browser_id: Option<Uuid>,
        #[serde(default)]
        url: Option<String>,
    },
    Terminal {
        terminal_id: Uuid,
        cwd: String,
    },
    Settings,
    Skills,
    Automations,
    Gallery {
        #[serde(default)]
        task_run_id: Option<server_contract::RunId>,
    },
    Recovery {
        original_type: String,
        #[serde(default)]
        payload: serde_json::Value,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeStatusResponse {
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    #[serde(default)]
    pub state: WorktreeRefreshStateResponse,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum WorktreeRefreshStateResponse {
    #[default]
    Pending,
    Refreshing,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiffSummaryResponse {
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderStatusResponse {
    pub provider: String,
    pub available: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ProvidersResponse(pub Vec<ProviderStatusResponse>);

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BackendPhaseResponse {
    #[default]
    Idle,
    Starting,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendIdentityResponse {
    pub manifest_path: PathBuf,
    pub source_commit: String,
    pub server_version: String,
    pub contract_revision: String,
    pub contract_fingerprint_sha256: String,
    pub binary_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendContractResponse {
    pub source_commit: String,
    pub server_version: String,
    pub revision: String,
    pub routes: usize,
}

impl Default for BackendContractResponse {
    fn default() -> Self {
        Self {
            source_commit: server_contract::SOURCE_COMMIT.to_owned(),
            server_version: server_contract::SERVER_VERSION.to_owned(),
            revision: server_contract::CONTRACT_REV.to_owned(),
            routes: server_contract::catalog().routes.len(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BackendResponse {
    #[serde(default)]
    pub phase: BackendPhaseResponse,
    pub base_url: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub projects: Vec<server_contract::Project>,
    pub identity: Option<BackendIdentityResponse>,
    #[serde(default)]
    pub contract: BackendContractResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionProjectResponse {
    pub id: server_contract::ProjectId,
    pub name: String,
    pub git_repo_path: String,
    pub is_general: bool,
    #[serde(default)]
    pub tasks: Vec<SessionTaskResponse>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionTaskResponse {
    pub id: server_contract::TaskId,
    pub title: String,
    pub status: server_contract::TaskStatus,
    pub awaiting_input: bool,
    pub updated_at: String,
    pub relative: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct SessionsResponse(pub Vec<SessionProjectResponse>);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthResponse {
    pub ok: bool,
    pub contract_revision: String,
}

/// `POST /api/v1/navigate`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenRequest {
    /// A `chro://` link: `chro://home`, `chro://task/<id>`,
    /// `chro://project/<id>`, `chro://settings/<section>`.
    pub target: String,
    /// `files`, `search` or `git`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
}

/// What a view command left the window showing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ViewApplied {
    pub applied: bool,
    pub layout: LayoutViewsResponse,
}

/// Why a view command was refused or did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRefusal {
    /// The request itself is wrong: an unparsable link, an unknown panel.
    Invalid(String),
    /// What it names does not exist here.
    NotFound(String),
    /// It could not run in this window.
    Failed(String),
}

impl CommandRefusal {
    fn status_and_code(&self) -> (StatusCode, &'static str, &str) {
        match self {
            Self::Invalid(message) => (StatusCode::BAD_REQUEST, "invalid_request", message),
            Self::NotFound(message) => (StatusCode::NOT_FOUND, "not_found", message),
            Self::Failed(message) => (StatusCode::INTERNAL_SERVER_ERROR, "failed", message),
        }
    }
}

impl IntoResponse for CommandRefusal {
    fn into_response(self) -> Response {
        let (status, code, message) = self.status_and_code();
        (
            status,
            Json(serde_json::json!({ "error": { "code": code, "message": message } })),
        )
            .into_response()
    }
}

/// How long a view command may take before the caller is told it timed out:
/// longer than the window waits for a link's session to load.
const VIEW_COMMAND_WAIT: Duration = Duration::from_secs(20);
const VIEW_COMMAND_POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetTabTitleRequest {
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandAppliedResponse {
    pub applied: bool,
}

#[derive(Clone)]
pub struct ApiState {
    surface: Arc<dyn LocalApiSurface>,
    bearer_token: Arc<str>,
    target: DiscoveryTarget,
    #[cfg(test)]
    readiness_notice: Option<Arc<tokio::sync::Notify>>,
}

impl ApiState {
    pub fn new(surface: Arc<dyn LocalApiSurface>) -> Self {
        let project_ids = surface.discovery_project_ids();
        Self {
            surface,
            bearer_token: Uuid::new_v4().simple().to_string().into(),
            #[cfg(test)]
            readiness_notice: None,
            target: DiscoveryTarget {
                window_id: Some(Uuid::new_v4()),
                project_ids,
            },
        }
    }

    pub fn with_target(mut self, target: DiscoveryTarget) -> Self {
        self.target = target;
        self
    }

    #[cfg(test)]
    fn with_token(surface: Arc<dyn LocalApiSurface>, bearer_token: impl Into<Arc<str>>) -> Self {
        Self {
            surface,
            bearer_token: bearer_token.into(),
            readiness_notice: None,
            target: DiscoveryTarget::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveryRecord {
    pub version: u32,
    pub base_url: String,
    pub pid: u32,
    pub instance_id: Uuid,
    pub started_at_unix_ms: u64,
    pub contract_revision: String,
    pub bearer_token: String,
    #[serde(default)]
    pub target: DiscoveryTarget,
}

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("no active Chro local API instance matched the requested target")]
    NoActiveDiscovery,
}

/// Build the route surface. Mirrors the reconstructed `/api/v1/*` map.
pub fn router(state: ApiState) -> Router {
    let token = state.bearer_token.clone();
    Router::new()
        .route("/api/v1/healthz", get(healthz))
        .route("/api/v1/layout/views", get(layout_views))
        .route("/api/v1/worktree/status", get(worktree_status))
        .route("/api/v1/worktree/diff-summary", get(diff_summary))
        .route("/api/v1/chat/providers", get(providers))
        .route("/api/v1/backend", get(backend))
        .route("/api/v1/backend/sessions", get(sessions))
        .route("/api/v1/tab/:id/title", post(set_tab_title))
        .route("/api/v1/navigate", post(navigate))
        .route("/api/v1/actions/:name", post(run_action))
        .route("/api/v1/accessibility", get(accessibility))
        .with_state(state)
        .layer(middleware::from_fn_with_state(token, authorize))
}

/// Bind a loopback listener, write the discovery records into the desktop
/// profile's `directory`, and serve until exit. Refresh and cleanup use the
/// same paths, so profiles never see each other's windows.
pub async fn serve_in(state: ApiState, directory: PathBuf) -> Result<(), ServerError> {
    serve_with_discovery(
        state,
        directory.join("local-api.json"),
        directory.join("local-api-instances"),
    )
    .await
}

async fn serve_with_discovery(
    state: ApiState,
    latest_path: PathBuf,
    instances_directory: PathBuf,
) -> Result<(), ServerError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let record = DiscoveryRecord {
        version: DISCOVERY_VERSION,
        base_url: format!("http://{addr}"),
        pid: std::process::id(),
        instance_id: Uuid::new_v4(),
        started_at_unix_ms: now_unix_ms(),
        contract_revision: server_contract::CONTRACT_REV.to_owned(),
        bearer_token: state.bearer_token.to_string(),
        target: state.target.clone(),
    };
    let instance_path = instances_directory.join(format!("{}.json", record.instance_id.simple()));
    write_discovery_at(&instance_path, &record)?;
    let _guard = DiscoveryGuard {
        instance_path: instance_path.clone(),
        latest_path: latest_path.clone(),
        instance_id: record.instance_id,
    };
    write_discovery_at(&latest_path, &record)?;
    #[cfg(test)]
    if let Some(notice) = &state.readiness_notice {
        notice.notify_one();
    }
    tracing::info!(target: "local-api", %addr, instance_id = %record.instance_id, "Listening on");
    let refresh_surface = state.surface.clone();
    let refresh_latest_path = latest_path;
    let refresh_task = tokio::spawn(async move {
        let mut record = record;
        let mut interval = tokio::time::interval(DISCOVERY_REFRESH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // The initial record already contains a snapshot, so do not spend the
        // first tick rewriting identical bytes.
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Err(error) = refresh_discovery_target(
                refresh_surface.as_ref(),
                &mut record,
                &instance_path,
                &refresh_latest_path,
            ) {
                tracing::debug!(target: "local-api", %error, "discovery target refresh failed");
            }
        }
    });
    let serve_result = axum::serve(listener, router(state)).await;
    refresh_task.abort();
    serve_result?;
    Ok(())
}

fn refresh_discovery_target(
    surface: &dyn LocalApiSurface,
    record: &mut DiscoveryRecord,
    instance_path: &FilePath,
    latest_path: &FilePath,
) -> Result<bool, ServerError> {
    let mut project_ids = surface.discovery_project_ids();
    project_ids.sort_unstable();
    project_ids.dedup();
    if project_ids == record.target.project_ids {
        return Ok(false);
    }
    record.target.project_ids = project_ids;
    write_discovery_at(instance_path, record)?;
    // Never steal the compatibility pointer from a newer app instance.
    if discovery_owned_by(latest_path, record.instance_id) {
        write_discovery_at(latest_path, record)?;
    }
    Ok(true)
}

async fn authorize(
    State(expected): State<Arc<str>>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    // This surface is for the native CLI and desktop process. A browser
    // request always carries Origin, so reject it even if a token has leaked;
    // there is deliberately no CORS/preflight escape hatch.
    if headers.contains_key(header::ORIGIN) {
        return Err(StatusCode::FORBIDDEN);
    }
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|provided| {
            server_contract::util::constant_time_eq(provided.as_bytes(), expected.as_bytes())
        });
    if !authorized {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(request).await)
}

/// Read all compatible, live local API instances of the desktop profile in
/// `directory`, newest first. Malformed, stale-PID and non-loopback records
/// are ignored; stale owned files are removed so a crashed app does not
/// poison future discovery.
pub fn read_discoveries(directory: &FilePath) -> Result<Vec<DiscoveryRecord>, ServerError> {
    read_discoveries_at(
        &directory.join("local-api.json"),
        &directory.join("local-api-instances"),
    )
}

pub fn select_discovery(
    directory: &FilePath,
    selector: &DiscoverySelector,
) -> Result<DiscoveryRecord, ServerError> {
    read_discoveries(directory)?
        .into_iter()
        .find(|record| discovery_matches(record, selector))
        .ok_or(ServerError::NoActiveDiscovery)
}

fn write_discovery_at(path: &FilePath, record: &DiscoveryRecord) -> Result<(), ServerError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = temporary_discovery_path(path, record.pid);
    write_private_file(&temporary, &serde_json::to_vec_pretty(record)?)?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

fn temporary_discovery_path(path: &FilePath, pid: u32) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("local-api.json");
    path.with_file_name(format!(".{file_name}.{pid}.tmp"))
}

#[cfg(unix)]
fn write_private_file(path: &FilePath, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(not(unix))]
fn write_private_file(path: &FilePath, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

struct DiscoveryGuard {
    instance_path: PathBuf,
    latest_path: PathBuf,
    instance_id: Uuid,
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        remove_if_owned(&self.instance_path, self.instance_id);
        remove_if_owned(&self.latest_path, self.instance_id);
    }
}

fn remove_if_owned(path: &FilePath, instance_id: Uuid) {
    if discovery_owned_by(path, instance_id) {
        let _ = std::fs::remove_file(path);
    }
}

fn discovery_owned_by(path: &FilePath, instance_id: Uuid) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<DiscoveryRecord>(&bytes).ok())
        .is_some_and(|record| record.instance_id == instance_id)
}

fn read_discoveries_at(
    latest_path: &FilePath,
    instances_dir: &FilePath,
) -> Result<Vec<DiscoveryRecord>, ServerError> {
    let mut paths = vec![latest_path.to_path_buf()];
    match std::fs::read_dir(instances_dir) {
        Ok(entries) => paths.extend(entries.filter_map(Result::ok).map(|entry| entry.path())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let system = sysinfo::System::new_all();
    let mut records = std::collections::HashMap::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<DiscoveryRecord>(&bytes) else {
            continue;
        };
        if !is_compatible_loopback_record(&record) {
            continue;
        }
        if system.process(sysinfo::Pid::from_u32(record.pid)).is_none() {
            remove_if_owned(&path, record.instance_id);
            continue;
        }
        records.entry(record.instance_id).or_insert(record);
    }
    let mut records = records.into_values().collect::<Vec<_>>();
    records.sort_by_key(|record| std::cmp::Reverse(record.started_at_unix_ms));
    Ok(records)
}

fn is_compatible_loopback_record(record: &DiscoveryRecord) -> bool {
    record.version == DISCOVERY_VERSION
        && record.contract_revision == server_contract::CONTRACT_REV
        && record
            .base_url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|port| port.parse::<u16>().ok())
            .is_some()
}

fn discovery_matches(record: &DiscoveryRecord, selector: &DiscoverySelector) -> bool {
    selector
        .instance_id
        .is_none_or(|id| record.instance_id == id)
        && selector
            .window_id
            .is_none_or(|id| record.target.window_id == Some(id))
        && selector
            .project_id
            .is_none_or(|id| record.target.project_ids.contains(&id))
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

async fn healthz() -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        contract_revision: server_contract::CONTRACT_REV.to_owned(),
    })
}

async fn layout_views(State(state): State<ApiState>) -> Json<LayoutViewsResponse> {
    Json(state.surface.layout_views())
}

async fn worktree_status(State(state): State<ApiState>) -> Json<WorktreeStatusResponse> {
    Json(state.surface.worktree_status())
}

async fn diff_summary(State(state): State<ApiState>) -> Json<DiffSummaryResponse> {
    Json(state.surface.diff_summary())
}

async fn providers(State(state): State<ApiState>) -> Json<ProvidersResponse> {
    Json(state.surface.providers())
}

async fn backend(State(state): State<ApiState>) -> Json<BackendResponse> {
    Json(state.surface.backend())
}

async fn sessions(State(state): State<ApiState>) -> Json<SessionsResponse> {
    Json(state.surface.sessions())
}

/// Wait for the window to apply a queued view command, then answer with the
/// layout it left, or with why it did not apply.
async fn settled(state: &ApiState, ticket: Result<u64, CommandRefusal>) -> Response {
    let ticket = match ticket {
        Ok(ticket) => ticket,
        Err(refusal) => return refusal.into_response(),
    };
    let deadline = tokio::time::Instant::now() + VIEW_COMMAND_WAIT;
    loop {
        match state.surface.command_outcome(ticket) {
            Some(Ok(())) => {
                return Json(ViewApplied {
                    applied: true,
                    layout: state.surface.layout_views(),
                })
                .into_response()
            }
            Some(Err(refusal)) => return refusal.into_response(),
            None => {}
        }
        if tokio::time::Instant::now() >= deadline {
            state.surface.forget_command(ticket);
            return (
                StatusCode::GATEWAY_TIMEOUT,
                Json(serde_json::json!({ "error": {
                    "code": "timeout",
                    "message": "the window did not apply it in time; it may be minimized or busy",
                } })),
            )
                .into_response();
        }
        tokio::time::sleep(VIEW_COMMAND_POLL).await;
    }
}

async fn navigate(State(state): State<ApiState>, Json(body): Json<OpenRequest>) -> Response {
    let ticket = state.surface.open(&body.target, body.panel.as_deref());
    settled(&state, ticket).await
}

async fn run_action(State(state): State<ApiState>, Path(name): Path<String>) -> Response {
    let ticket = state.surface.run_action(&name);
    settled(&state, ticket).await
}

async fn accessibility(State(state): State<ApiState>) -> Json<serde_json::Value> {
    Json(state.surface.accessibility_tree())
}

async fn set_tab_title(
    State(state): State<ApiState>,
    Path(id): Path<Uuid>,
    Json(body): Json<SetTabTitleRequest>,
) -> Json<CommandAppliedResponse> {
    let applied = state.surface.set_tab_title(id, body.title);
    Json(CommandAppliedResponse { applied })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;

    #[derive(Default)]
    struct FakeSurface;

    impl LocalApiSurface for FakeSurface {
        fn layout_views(&self) -> LayoutViewsResponse {
            LayoutViewsResponse::default()
        }
        fn worktree_status(&self) -> WorktreeStatusResponse {
            WorktreeStatusResponse::default()
        }
        fn diff_summary(&self) -> DiffSummaryResponse {
            DiffSummaryResponse::default()
        }
        fn providers(&self) -> ProvidersResponse {
            ProvidersResponse::default()
        }
        fn backend(&self) -> BackendResponse {
            BackendResponse {
                phase: BackendPhaseResponse::Ready,
                ..BackendResponse::default()
            }
        }
        fn sessions(&self) -> SessionsResponse {
            SessionsResponse::default()
        }
        fn set_tab_title(&self, _tab: Uuid, title: String) -> bool {
            !title.trim().is_empty()
        }
        fn open(&self, link: &str, _panel: Option<&str>) -> Result<u64, CommandRefusal> {
            match link {
                "chro://home" => Ok(1),
                "chro://settings/nowhere" => Ok(2),
                "chro://slow" => Ok(3),
                _ => Err(CommandRefusal::Invalid(format!("not a link: {link}"))),
            }
        }
        fn run_action(&self, name: &str) -> Result<u64, CommandRefusal> {
            match name {
                "close-tab" => Ok(1),
                _ => Err(CommandRefusal::NotFound(format!("no action {name}"))),
            }
        }
        fn command_outcome(&self, ticket: u64) -> Option<Result<(), CommandRefusal>> {
            match ticket {
                1 => Some(Ok(())),
                2 => Some(Err(CommandRefusal::NotFound("Could not find it".into()))),
                _ => None,
            }
        }
        fn forget_command(&self, _ticket: u64) {}
        fn accessibility_tree(&self) -> serde_json::Value {
            serde_json::json!({ "role": "Window", "label": "Chro" })
        }
    }

    struct ProjectSurface(std::sync::Mutex<Vec<Uuid>>);

    impl LocalApiSurface for ProjectSurface {
        fn layout_views(&self) -> LayoutViewsResponse {
            LayoutViewsResponse::default()
        }
        fn worktree_status(&self) -> WorktreeStatusResponse {
            WorktreeStatusResponse::default()
        }
        fn diff_summary(&self) -> DiffSummaryResponse {
            DiffSummaryResponse::default()
        }
        fn providers(&self) -> ProvidersResponse {
            ProvidersResponse::default()
        }
        fn backend(&self) -> BackendResponse {
            BackendResponse::default()
        }
        fn sessions(&self) -> SessionsResponse {
            SessionsResponse::default()
        }
        fn set_tab_title(&self, _tab: Uuid, _title: String) -> bool {
            false
        }
        fn open(&self, _link: &str, _panel: Option<&str>) -> Result<u64, CommandRefusal> {
            Err(CommandRefusal::Failed("no window".into()))
        }
        fn run_action(&self, _name: &str) -> Result<u64, CommandRefusal> {
            Err(CommandRefusal::Failed("no window".into()))
        }
        fn command_outcome(&self, _ticket: u64) -> Option<Result<(), CommandRefusal>> {
            None
        }
        fn forget_command(&self, _ticket: u64) {}
        fn accessibility_tree(&self) -> serde_json::Value {
            serde_json::Value::Null
        }
        fn discovery_project_ids(&self) -> Vec<Uuid> {
            self.0.lock().unwrap().clone()
        }
    }

    #[tokio::test]
    async fn profile_server_keeps_discovery_and_cleanup_in_its_directory() {
        let directory = tempfile::tempdir().unwrap();
        let latest = directory.path().join("local-api.json");
        let ready = Arc::new(tokio::sync::Notify::new());
        let mut state = ApiState::with_token(Arc::new(FakeSurface), "isolated-test-token");
        state.readiness_notice = Some(ready.clone());
        let server = tokio::spawn(serve_in(state, directory.path().to_path_buf()));
        tokio::time::timeout(std::time::Duration::from_secs(2), ready.notified())
            .await
            .unwrap();
        let record: DiscoveryRecord =
            serde_json::from_slice(&std::fs::read(&latest).unwrap()).unwrap();
        let instance = directory
            .path()
            .join("local-api-instances")
            .join(format!("{}.json", record.instance_id.simple()));
        assert!(instance.exists());
        assert_eq!(record.bearer_token, "isolated-test-token");
        // The published address and credential must reach this live server.
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let address = record.base_url.strip_prefix("http://").unwrap();
        let mut connection = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET /api/v1/healthz HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            record.bearer_token
        );
        connection.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(2),
            connection.read_to_end(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let body = response.split_once("\r\n\r\n").unwrap().1;
        let health: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(health["ok"], true);
        server.abort();
        let _ = server.await;
        assert!(!latest.exists());
        assert!(!instance.exists());
    }

    #[test]
    fn concrete_snapshot_dtos_round_trip_every_nested_identity() {
        let pane_id = Uuid::new_v4();
        let tab_id = Uuid::new_v4();
        let run_id = server_contract::RunId::from_uuid(Uuid::new_v4());
        let layout = LayoutViewsResponse {
            focused_pane_id: Some(pane_id),
            panes: vec![LayoutPaneResponse {
                id: pane_id,
                active_tab_id: Some(tab_id),
                tabs: vec![LayoutTabResponse {
                    id: tab_id,
                    title: "Diff".into(),
                    kind: LayoutTabKindResponse::Diff { run_id },
                }],
            }],
        };
        let encoded = serde_json::to_value(&layout).unwrap();
        assert_eq!(encoded["focused_pane_id"], pane_id.to_string());
        assert_eq!(encoded["panes"][0]["tabs"][0]["kind"]["type"], "diff");
        assert_eq!(
            encoded["panes"][0]["tabs"][0]["kind"]["run_id"],
            run_id.to_string()
        );
        assert_eq!(
            serde_json::from_value::<LayoutViewsResponse>(encoded).unwrap(),
            layout
        );

        let backend = BackendResponse::default();
        assert_eq!(backend.phase, BackendPhaseResponse::Idle);
        assert_eq!(backend.contract.revision, server_contract::CONTRACT_REV);
        assert_eq!(
            backend.contract.routes,
            server_contract::catalog().routes.len()
        );
    }

    #[tokio::test]
    async fn every_route_requires_the_discovery_bearer_token() {
        let app = router(ApiState::with_token(Arc::new(FakeSurface), "secret"));
        let routes = [
            ("GET", "/api/v1/healthz"),
            ("GET", "/api/v1/layout/views"),
            ("GET", "/api/v1/worktree/status"),
            ("GET", "/api/v1/worktree/diff-summary"),
            ("GET", "/api/v1/chat/providers"),
            ("GET", "/api/v1/backend"),
            ("GET", "/api/v1/backend/sessions"),
            (
                "POST",
                "/api/v1/tab/00000000-0000-0000-0000-000000000000/title",
            ),
            ("POST", "/api/v1/navigate"),
            ("POST", "/api/v1/actions/close-tab"),
            ("GET", "/api/v1/accessibility"),
        ];
        for (method, uri) in routes {
            let unauthorized = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                unauthorized.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {uri}"
            );
        }

        let authorized = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/healthz")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authorized.status(), StatusCode::OK);
        let health = serde_json::from_slice::<HealthResponse>(
            &axum::body::to_bytes(authorized.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            health,
            HealthResponse {
                ok: true,
                contract_revision: server_contract::CONTRACT_REV.into(),
            }
        );

        let browser_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/healthz")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .header(header::ORIGIN, "https://attacker.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(browser_origin.status(), StatusCode::FORBIDDEN);

        let applied = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/tab/00000000-0000-0000-0000-000000000000/title")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"title":"Renamed"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(applied.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<CommandAppliedResponse>(
                &axum::body::to_bytes(applied.into_body(), usize::MAX)
                    .await
                    .unwrap()
            )
            .unwrap(),
            CommandAppliedResponse { applied: true }
        );
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    #[tokio::test]
    async fn view_commands_answer_once_applied_or_with_why_not() {
        let app = router(ApiState::with_token(Arc::new(FakeSurface), "secret"));

        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/navigate",
            r#"{"target":"chro://home"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["applied"], true);
        assert!(body["layout"].is_object());

        let (status, body) = call(&app, "POST", "/api/v1/navigate", r#"{"target":"home"}"#).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "invalid_request");

        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/navigate",
            r#"{"target":"chro://settings/nowhere"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["message"], "Could not find it");

        let (status, _) = call(&app, "POST", "/api/v1/actions/close-tab", "").await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = call(&app, "POST", "/api/v1/actions/quit", "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "not_found");

        let (status, body) = call(&app, "GET", "/api/v1/accessibility", "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["label"], "Chro");
    }

    #[tokio::test(start_paused = true)]
    async fn a_view_command_the_window_never_applies_times_out() {
        let app = router(ApiState::with_token(Arc::new(FakeSurface), "secret"));
        let (status, body) = call(
            &app,
            "POST",
            "/api/v1/navigate",
            r#"{"target":"chro://slow"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(body["error"]["code"], "timeout");
    }

    #[test]
    fn discovery_is_atomic_private_versioned_and_owner_cleaned() {
        let directory = tempfile::tempdir().unwrap();
        let latest_path = directory.path().join("local-api.json");
        let instance_path = directory.path().join("instance.json");
        let record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            base_url: "http://127.0.0.1:4321".into(),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 42,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "secret".into(),
            target: DiscoveryTarget::default(),
        };
        write_discovery_at(&latest_path, &record).unwrap();
        write_discovery_at(&instance_path, &record).unwrap();
        assert_eq!(
            serde_json::from_slice::<DiscoveryRecord>(&std::fs::read(&latest_path).unwrap())
                .unwrap(),
            record
        );
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&latest_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(!temporary_discovery_path(&latest_path, record.pid).exists());

        {
            let stale_guard = DiscoveryGuard {
                instance_path: instance_path.clone(),
                latest_path: latest_path.clone(),
                instance_id: Uuid::new_v4(),
            };
            drop(stale_guard);
        }
        assert!(latest_path.exists());
        assert!(instance_path.exists());
        drop(DiscoveryGuard {
            instance_path: instance_path.clone(),
            latest_path: latest_path.clone(),
            instance_id: record.instance_id,
        });
        assert!(!latest_path.exists());
        assert!(!instance_path.exists());
    }

    #[test]
    fn discovery_registry_prunes_stale_processes_and_selects_target() {
        let directory = tempfile::tempdir().unwrap();
        let latest_path = directory.path().join("local-api.json");
        let instances_dir = directory.path().join("instances");
        let project_id = Uuid::new_v4();
        let older_window = Uuid::new_v4();
        let newer_window = Uuid::new_v4();
        let older = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            base_url: "http://127.0.0.1:4101".into(),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 10,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "older".into(),
            target: DiscoveryTarget {
                window_id: Some(older_window),
                project_ids: vec![project_id],
            },
        };
        let newer = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            base_url: "http://127.0.0.1:4102".into(),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 20,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "newer".into(),
            target: DiscoveryTarget {
                window_id: Some(newer_window),
                project_ids: Vec::new(),
            },
        };
        let stale = DiscoveryRecord {
            pid: u32::MAX,
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 30,
            bearer_token: "stale".into(),
            ..newer.clone()
        };
        let older_path = instances_dir.join("older.json");
        let newer_path = instances_dir.join("newer.json");
        let stale_path = instances_dir.join("stale.json");
        write_discovery_at(&older_path, &older).unwrap();
        write_discovery_at(&newer_path, &newer).unwrap();
        write_discovery_at(&stale_path, &stale).unwrap();
        write_discovery_at(&latest_path, &newer).unwrap();

        let records = read_discoveries_at(&latest_path, &instances_dir).unwrap();
        assert_eq!(records, vec![newer.clone(), older.clone()]);
        assert!(!stale_path.exists());
        assert!(discovery_matches(
            &older,
            &DiscoverySelector {
                project_id: Some(project_id),
                ..DiscoverySelector::default()
            }
        ));
        assert!(discovery_matches(
            &newer,
            &DiscoverySelector {
                window_id: Some(newer_window),
                ..DiscoverySelector::default()
            }
        ));
        assert!(!discovery_matches(
            &newer,
            &DiscoverySelector {
                window_id: Some(older_window),
                ..DiscoverySelector::default()
            }
        ));
    }

    #[test]
    fn discovery_project_membership_refreshes_without_stealing_latest_pointer() {
        let directory = tempfile::tempdir().unwrap();
        let instance_path = directory.path().join("instance.json");
        let latest_path = directory.path().join("local-api.json");
        let initial_project = Uuid::new_v4();
        let added_project = Uuid::new_v4();
        let surface = ProjectSurface(std::sync::Mutex::new(vec![initial_project]));
        let mut record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            base_url: "http://127.0.0.1:4321".into(),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 42,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "secret".into(),
            target: DiscoveryTarget {
                window_id: Some(Uuid::new_v4()),
                project_ids: vec![initial_project],
            },
        };
        write_discovery_at(&instance_path, &record).unwrap();
        write_discovery_at(&latest_path, &record).unwrap();

        *surface.0.lock().unwrap() = vec![added_project, initial_project, added_project];
        assert!(
            refresh_discovery_target(&surface, &mut record, &instance_path, &latest_path,).unwrap()
        );
        assert_eq!(record.target.project_ids.len(), 2);
        assert_eq!(
            serde_json::from_slice::<DiscoveryRecord>(&std::fs::read(&latest_path).unwrap())
                .unwrap()
                .target
                .project_ids,
            record.target.project_ids
        );

        let newer = DiscoveryRecord {
            instance_id: Uuid::new_v4(),
            ..record.clone()
        };
        write_discovery_at(&latest_path, &newer).unwrap();
        *surface.0.lock().unwrap() = Vec::new();
        assert!(
            refresh_discovery_target(&surface, &mut record, &instance_path, &latest_path,).unwrap()
        );
        assert_eq!(
            serde_json::from_slice::<DiscoveryRecord>(&std::fs::read(&latest_path).unwrap())
                .unwrap()
                .instance_id,
            newer.instance_id
        );
    }
}
