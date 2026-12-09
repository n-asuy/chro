//! Typed HTTP client for the backend's loopback surface.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use server_contract::{
    paths, AppearanceConfigEnvelope, ApprovalDetailResponse, ApprovalRequest,
    ApprovalsListResponse, BranchListResponse, BranchStatusResponse, CbaseDocument,
    CbasePersistResponse, CbaseQueryRequest, CleanupWorktreesRequest, CleanupWorktreesResponse,
    CliStatusResponse, CommitRequest, CommitResponse, CopyEntryRequest, CopyEntryResponse,
    CreateApprovalRequest, CreateDirectoryRequest, CreateDirectoryResponse, CreateMergeRequest,
    CurrentBranchResponse, DecoratedTreeResponse, DeleteProjectFileResponse, DiffQuery,
    DiscardFilesRequest, EditorConfigEnvelope, ExecutorInstallStatusResult,
    ExecutorProfileEnvelope, FlagRegistryResponse, GitStatusResponse, HttpMethod, McpConfigQuery,
    McpConfigResponse, McpConfigSaveResponse, McpStatusResult, MediaEnvelope, MediaQuery,
    MergeEnvelope, MergeId, MergeListResponse, MergeSettingsEnvelope, MergeTaskRunRequest,
    MergeTaskRunResponse, NotificationConfigEnvelope, PathProbeBatchResponse, PathProbeRequest,
    PiCredentialInfo, PiCredentialMutationResult, PiModelOption, PreferencesEnvelope,
    ProjectFileEnvelope, ProjectFileQuery, QueueTaskMessageResponse, RebaseTaskRunRequest,
    RebaseTaskRunResponse, RenameEntryRequest, RenameEntryResponse, ReorderTasksRequest,
    RevealInFinderRequest, RouteSpec, RunId, SaveMcpConfigRequest, SendQueuedMessageNowResponse,
    SetPropertyRequest, StageRequest, TaskContextRefsEnvelope, TaskDiffResponse,
    TaskExchangeTurnsResponse, TaskRunAbsolutePathResponse, TaskRunEntriesQuery,
    TaskRunFileEnvelope, TaskRunFileQuery, TaskRunRevealRequest, Transport, UiStateEnvelope,
    UiStatePatch, UnstageRequest, UpdateAppearanceConfigRequest, UpdateEditorConfigRequest,
    UpdateExecutorProfileRequest, UpdateMergeSettingsRequest, UpdateMergeStatusRequest,
    UpdateNotificationConfigRequest, UpdatePreferencesRequest, WorkingDiffResponse,
    WorktreeInfoResponse, WorktreeSizesResponse, WriteBinaryFileMultipart, WriteBinaryFileResponse,
    WriteProjectFileRequest,
};

use crate::stream::{subscribe_with_auth, StreamEvent};
use crate::types::{
    CreateTaskRequest, EnsureProjectRequest, HealthResponse, ImageEnvelope, ImageMetadataResponse,
    ImageUploadMultipart, MetadataQuery, Project, ProjectEntriesEnvelope, ProjectEntriesQuery,
    ProjectEnvelope, ProjectId, ProjectSearchQuery, ProjectSearchResponse, ProjectsEnvelope,
    SendTaskMessageRequest, SetProjectBadgeColorRequest, SkillsEnvelope, StartedExecution, Task,
    TaskEnvelope, TaskId, TaskLastMessageResponse,
};
use crate::RepoEventStreamEvent;

fn server_error_detail(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(message) = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
            .or_else(|| value.get("error").and_then(serde_json::Value::as_str))
        {
            return message.to_owned();
        }
    }
    body.trim().to_owned()
}

/// Return only server-authored detail, so callers can localize transport failures.
pub fn session_response_detail(error: &anyhow::Error) -> Option<&str> {
    error
        .downcast_ref::<SessionResponseError>()
        .and_then(|error| error.detail.as_deref())
}

#[derive(Debug)]
struct SessionResponseError {
    operation: &'static str,
    status: reqwest::StatusCode,
    detail: Option<String>,
}

impl std::fmt::Display for SessionResponseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => formatter.write_str(detail),
            None => write!(formatter, "{} failed: {}", self.operation, self.status),
        }
    }
}

impl std::error::Error for SessionResponseError {}

/// How long a read may take before the client gives up. Reads are refreshed
/// constantly and a stalled sidecar must not freeze the panel behind them.
pub const SIDECAR_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a request that hands work to git may take. A squash into a large
/// checkout, a push over a slow link, or a write that waits out SQLite's busy
/// timeout all outlive a read, and the sidecar caps none of them: it runs the
/// operation to completion. A client-side cap below that would only report a
/// failure for work that goes on to land.
pub const GIT_OPERATION_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Thin typed wrapper over the backend's HTTP surface. Loopback-only, so no
/// TLS and generous-but-bounded timeouts.
///
/// One client, with the timeout chosen per call rather than per client. Most
/// RPC answers from memory or SQLite, where a stall means the process is
/// wedged. The handful of endpoints whose cost scales with the repository on
/// disk (cutting a worktree, walking it for sizes, spawning an executor) go
/// through `git_paced`: they are slow on a large repository without anything
/// being wrong, and cutting them off at the RPC timeout would report a failure
/// for work the backend goes on to finish.
#[derive(Debug, Clone)]
pub struct BackendClient {
    base_url: String,
    http: reqwest::Client,
    auth_token: Option<Arc<str>>,
}

/// Lifts a request off the read timeout for work whose length belongs to the
/// repository, not to the client.
fn git_paced(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    request.timeout(GIT_OPERATION_TIMEOUT)
}

pub use backend_protocol::client::{
    scoped_asset_file_url, scoped_binary_file_url, scoped_editor_asset_file_url,
    workspace_asset_file_url, workspace_binary_file_url, GitScope, PathProbeScope, RawHttpBody,
    RawHttpResponse, WorkspaceScope,
};

fn project_envelope_from_run(envelope: TaskRunFileEnvelope) -> ProjectFileEnvelope {
    ProjectFileEnvelope {
        file: server_contract::ProjectFile {
            relative_path: envelope.file.relative_path,
            content: envelope.file.content,
            size: envelope.file.size,
            truncated: envelope.file.truncated,
            modified_at: envelope.file.modified_at,
            revision: envelope.file.revision,
        },
    }
}

impl BackendClient {
    pub fn new(base_url: impl Into<String>) -> BackendClient {
        let base_url = base_url.into();
        let auth_token = crate::auth::token_for_url(&base_url);
        Self::with_optional_token(base_url, auth_token)
    }

    pub fn with_bearer_token(
        base_url: impl Into<String>,
        token: impl Into<Arc<str>>,
    ) -> BackendClient {
        Self::with_optional_token(base_url.into(), Some(token.into()))
    }

    fn with_optional_token(base_url: String, auth_token: Option<Arc<str>>) -> BackendClient {
        let mut default_headers = reqwest::header::HeaderMap::new();
        if let Some(token) = &auth_token {
            let value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                .expect("generated sidecar bearer is a valid header");
            default_headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        // Keep-alive retention is bounded: reqwest's default keeps every
        // connection a burst ever opened alive for 90 seconds, so on a busy
        // workspace the descriptor count settles at the burst peak times two
        // processes. Bursts still open as many sockets as they need; the
        // surplus just closes when the response finishes.
        let http = reqwest::Client::builder()
            .timeout(SIDECAR_READ_TIMEOUT)
            .pool_max_idle_per_host(8)
            .default_headers(default_headers)
            .build()
            .expect("reqwest client");
        BackendClient {
            base_url,
            http,
            auth_token,
        }
    }

    pub(crate) fn without_auth(base_url: impl Into<String>) -> BackendClient {
        Self::with_optional_token(base_url.into(), None)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn subscribe_app_events(
        &self,
    ) -> tokio::sync::mpsc::UnboundedReceiver<crate::AppEventStreamEvent> {
        crate::app_events::subscribe_app_events_with_auth(&self.base_url, self.auth_token.clone())
    }

    pub fn subscribe_browser(
        &self,
        query: server_contract::BrowserQuery,
    ) -> crate::BrowserSubscription {
        crate::browser_stream::subscribe_browser_with_auth(
            &self.base_url,
            query,
            self.auth_token.clone(),
        )
    }

    /// Subscribe to the notification-only repository event stream for one
    /// exact checkout/worktree. Unlike patch streams this has no initial
    /// document and may legitimately remain silent indefinitely.
    pub fn subscribe_repo_events(
        &self,
        scope: GitScope,
    ) -> tokio::sync::mpsc::UnboundedReceiver<RepoEventStreamEvent> {
        crate::repo_events::subscribe_repo_events_with_auth(
            &self.base_url,
            &scope.repo_events_path(),
            self.auth_token.clone(),
        )
    }

    /// Emit one server-owned UI command into the shared app event stream.
    /// This is deliberately typed and fire-and-forget: the `204` only confirms
    /// publication, while the stream remains the authoritative delivery path.
    pub async fn trigger_ui_event(&self, request: &server_contract::UiEventRequest) -> Result<()> {
        self.empty_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::UI_EVENTS))
                .json(request),
            "trigger UI event",
        )
        .await
    }

    /// Canonical live combined diff for a run. The server emits JSON Patch
    /// entries under `/diffs`; omitting `stats_only` matches the full-content
    /// diff tab while `Some(true)` powers lightweight file summaries.
    pub fn subscribe_run_diff(
        &self,
        run_id: server_contract::RunId,
        stats_only: Option<bool>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        self.subscribe_run_diff_scoped(run_id, stats_only, None)
    }

    pub fn subscribe_run_diff_scoped(
        &self,
        run_id: server_contract::RunId,
        stats_only: Option<bool>,
        scope: Option<server_contract::DiffScope>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        subscribe_with_auth(
            &self.base_url,
            &paths::run_diff_stream_scoped(run_id, stats_only, scope),
            serde_json::json!({ "diffs": {}, "approvals": {} }),
            self.auth_token.clone(),
        )
    }

    async fn json_response<T>(
        &self,
        request: reqwest::RequestBuilder,
        operation: &'static str,
    ) -> Result<T>
    where
        T: serde::de::DeserializeOwned,
    {
        let response = request
            .send()
            .await
            .with_context(|| format!("{operation} request"))?;
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            let detail = server_error_detail(&detail);
            if detail.is_empty() {
                bail!("{operation} failed: {status}");
            }
            bail!("{operation} failed: {status}: {detail}");
        }
        response
            .json()
            .await
            .with_context(|| format!("decode {operation} response"))
    }

    async fn session_json_response<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        operation: &'static str,
    ) -> Result<T> {
        let response = request
            .send()
            .await
            .with_context(|| format!("{operation} request"))?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            let detail = body.trim();
            let detail = if detail
                .get(..12)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bad request:"))
            {
                detail[12..].trim()
            } else {
                detail
            };
            return Err(SessionResponseError {
                operation,
                status,
                detail: (!detail.is_empty()).then(|| detail.to_owned()),
            }
            .into());
        }
        response
            .json()
            .await
            .with_context(|| format!("decode {operation} response"))
    }

    async fn empty_response(
        &self,
        request: reqwest::RequestBuilder,
        operation: &'static str,
    ) -> Result<()> {
        let response = request
            .send()
            .await
            .with_context(|| format!("{operation} request"))?;
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            let detail = server_error_detail(&detail);
            if detail.is_empty() {
                bail!("{operation} failed: {status}");
            }
            bail!("{operation} failed: {status}: {detail}");
        }
        Ok(())
    }

    /// Current global executor default plus every configured runtime variant.
    pub async fn executor_profile(&self) -> Result<ExecutorProfileEnvelope> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::EXECUTOR_PROFILE))
            .send()
            .await
            .context("executor profile request")?;
        if !response.status().is_success() {
            bail!("executor profile request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode executor profile envelope")
    }

    /// Probe Git and every supported agent executable using the same server-side
    /// PATH resolution the executor will use when a task starts.
    pub async fn executor_install_status(&self) -> Result<ExecutorInstallStatusResult> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::EXECUTOR_INSTALL_STATUS
            )),
            "executor install status",
        )
        .await
    }

    /// Persist the default coding agent used for newly-created sessions.
    /// Clearing `variant` is represented by `Some(None)`, matching the
    /// original renderer's executor switch semantics.
    pub async fn update_executor_profile(
        &self,
        request: &UpdateExecutorProfileRequest,
    ) -> Result<ExecutorProfileEnvelope> {
        self.json_response(
            self.http
                .put(format!("{}{}", self.base_url, paths::EXECUTOR_PROFILE))
                .json(request),
            "update executor profile",
        )
        .await
    }

    /// Last-good agent catalogs, optionally refreshed off the UI thread.
    pub async fn agent_models(
        &self,
        refresh: bool,
    ) -> Result<Vec<server_contract::model_catalog::AgentModelOption>> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::EXECUTOR_MODELS))
            .timeout(Duration::from_secs(25))
            .query(&[("refresh", refresh)])
            .send()
            .await
            .context("agent model catalog request")?;
        response
            .error_for_status()?
            .json()
            .await
            .context("decode agent model catalog")
    }

    pub async fn antigravity_models(
        &self,
    ) -> Result<Vec<server_contract::model_catalog::AgentModelOption>> {
        #[derive(serde::Deserialize)]
        struct Model {
            value: String,
            label: String,
        }
        let models: Vec<Model> = self
            .http
            .get(format!("{}/rpc/executor/antigravity/models", self.base_url))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(models
            .into_iter()
            .map(|m| {
                server_contract::model_catalog::AgentModelOption::plain(
                    crate::BaseCodingAgent::Antigravity,
                    m.value,
                    m.label,
                )
            })
            .collect())
    }

    /// Provider-driven pi model list. An empty response is valid when pi is
    /// unavailable or has no configured credentials.
    pub async fn pi_models(&self) -> Result<Vec<PiModelOption>> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::EXECUTOR_PI_MODELS))
            .send()
            .await
            .context("pi models request")?;
        if !response.status().is_success() {
            bail!("pi models request failed: {}", response.status());
        }
        response.json().await.context("decode pi model list")
    }

    /// Providers configured in pi's auth store. Secret material is never
    /// returned by this endpoint.
    pub async fn pi_credentials(&self) -> Result<Vec<PiCredentialInfo>> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::EXECUTOR_PI_CREDENTIALS
            )),
            "pi credentials",
        )
        .await
    }

    /// Write-only API-key mutation for pi's own credential store.
    pub async fn set_pi_api_key(
        &self,
        provider: &str,
        key: &str,
    ) -> Result<PiCredentialMutationResult> {
        self.json_response(
            self.http
                .put(format!("{}{}", self.base_url, paths::EXECUTOR_PI_API_KEY))
                .json(&server_contract::SetPiApiKeyRequest {
                    provider: provider.to_owned(),
                    key: key.to_owned(),
                }),
            "set pi API key",
        )
        .await
    }

    pub async fn delete_pi_credential(&self, provider: &str) -> Result<PiCredentialMutationResult> {
        self.json_response(
            self.http
                .delete(format!("{}{}", self.base_url, paths::EXECUTOR_PI_API_KEY))
                .query(&server_contract::PiProviderQuery {
                    provider: provider.to_owned(),
                }),
            "delete pi credential",
        )
        .await
    }

    pub async fn mcp_config(
        &self,
        executor: Option<server_contract::BaseCodingAgent>,
    ) -> Result<McpConfigResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::MCP_CONFIG))
                .query(&McpConfigQuery { executor }),
            "MCP config",
        )
        .await
    }

    pub async fn save_mcp_config(
        &self,
        request: &SaveMcpConfigRequest,
    ) -> Result<McpConfigSaveResponse> {
        self.json_response(
            self.http
                .put(format!("{}{}", self.base_url, paths::MCP_CONFIG))
                .query(&McpConfigQuery {
                    executor: request.executor,
                })
                .json(request),
            "save MCP config",
        )
        .await
    }

    pub async fn mcp_status(
        &self,
        executor: Option<server_contract::BaseCodingAgent>,
    ) -> Result<McpStatusResult> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::EXECUTOR_MCP_STATUS))
                .query(&server_contract::CheckMcpStatusQuery { executor }),
            "MCP status",
        )
        .await
    }

    /// Resolve the exact agent and chro binaries the pinned server would run,
    /// including version/source facts and latest-release drift.
    pub async fn cli_status(&self) -> Result<CliStatusResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::CLI_STATUS)),
            "CLI status",
        )
        .await
    }

    pub async fn editor_config(&self) -> Result<EditorConfigEnvelope> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::PREFERENCES_EDITOR)),
            "editor preferences",
        )
        .await
    }

    pub async fn appearance_config(&self) -> Result<AppearanceConfigEnvelope> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::PREFERENCES_APPEARANCE
            )),
            "appearance preferences",
        )
        .await
    }

    pub async fn update_appearance_config(
        &self,
        request: &UpdateAppearanceConfigRequest,
    ) -> Result<AppearanceConfigEnvelope> {
        self.json_response(
            self.http
                .put(format!(
                    "{}{}",
                    self.base_url,
                    paths::PREFERENCES_APPEARANCE
                ))
                .json(request),
            "update appearance preferences",
        )
        .await
    }

    pub async fn preferences(&self) -> Result<PreferencesEnvelope> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::PREFERENCES)),
            "preferences",
        )
        .await
    }

    pub async fn update_preferences(
        &self,
        request: &UpdatePreferencesRequest,
    ) -> Result<PreferencesEnvelope> {
        self.json_response(
            self.http
                .put(format!("{}{}", self.base_url, paths::PREFERENCES))
                .json(request),
            "update preferences",
        )
        .await
    }

    pub async fn update_editor_config(
        &self,
        request: &UpdateEditorConfigRequest,
    ) -> Result<EditorConfigEnvelope> {
        self.json_response(
            self.http
                .put(format!("{}{}", self.base_url, paths::PREFERENCES_EDITOR))
                .json(request),
            "update editor preferences",
        )
        .await
    }

    pub async fn notification_config(&self) -> Result<NotificationConfigEnvelope> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::PREFERENCES_NOTIFICATIONS
            )),
            "notification preferences",
        )
        .await
    }

    pub async fn update_notification_config(
        &self,
        request: &UpdateNotificationConfigRequest,
    ) -> Result<NotificationConfigEnvelope> {
        self.json_response(
            self.http
                .put(format!(
                    "{}{}",
                    self.base_url,
                    paths::PREFERENCES_NOTIFICATIONS
                ))
                .json(request),
            "update notification preferences",
        )
        .await
    }

    pub async fn merge_settings(&self) -> Result<MergeSettingsEnvelope> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::PREFERENCES_MERGE)),
            "merge settings",
        )
        .await
    }

    pub async fn update_merge_settings(
        &self,
        request: &UpdateMergeSettingsRequest,
    ) -> Result<MergeSettingsEnvelope> {
        self.json_response(
            self.http
                .put(format!("{}{}", self.base_url, paths::PREFERENCES_MERGE))
                .json(request),
            "update merge settings",
        )
        .await
    }

    pub async fn worktree_info(&self) -> Result<WorktreeInfoResponse> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::DEVELOPER_WORKTREE_INFO
            )),
            "developer worktree info",
        )
        .await
    }

    pub async fn worktree_sizes(&self) -> Result<WorktreeSizesResponse> {
        self.json_response(
            git_paced(self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::DEVELOPER_WORKTREE_SIZES
            ))),
            "developer worktree sizes",
        )
        .await
    }

    pub async fn cleanup_worktrees(
        &self,
        paths_to_clean: Option<Vec<String>>,
    ) -> Result<CleanupWorktreesResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!(
                        "{}{}",
                        self.base_url,
                        paths::DEVELOPER_WORKTREE_CLEANUP
                    ))
                    .json(&CleanupWorktreesRequest {
                        paths: paths_to_clean,
                    }),
            ),
            "developer worktree cleanup",
        )
        .await
    }

    pub async fn flag_registry(&self) -> Result<FlagRegistryResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::FLAGS_REGISTRY)),
            "feature flag registry",
        )
        .await
    }

    /// Execute any generated HTTP route without discarding response bytes or
    /// unknown JSON fields. Typed methods below project selected routes from
    /// this complete transport surface.
    pub async fn execute_raw(
        &self,
        route: &RouteSpec,
        concrete_path: &str,
        query: &[(String, String)],
        body: Option<&RawHttpBody>,
    ) -> Result<RawHttpResponse> {
        if route.transport != Transport::Http {
            bail!(
                "{} {} is not an HTTP route",
                route.method.as_str(),
                route.path
            );
        }
        if !route.matches_concrete_path(concrete_path) {
            bail!(
                "concrete path {concrete_path} does not match contract template {}",
                route.path
            );
        }
        let method = match route.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Patch => reqwest::Method::PATCH,
            HttpMethod::Delete => reqwest::Method::DELETE,
        };
        let mut request = self
            .http
            .request(method, format!("{}{}", self.base_url, concrete_path))
            .query(query);
        if let Some(body) = body {
            if let Some(content_type) = &body.content_type {
                request = request.header(reqwest::header::CONTENT_TYPE, content_type);
            }
            request = request.body(body.bytes.clone());
        }
        let response = request.send().await.context("raw contract request")?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str().to_string(), value.as_bytes().to_vec()))
            .collect();
        let body = response
            .bytes()
            .await
            .context("read raw contract response")?
            .to_vec();
        Ok(RawHttpResponse {
            status,
            headers,
            body,
        })
    }

    pub fn subscribe_raw(
        &self,
        route: &RouteSpec,
        concrete_path: &str,
        root: serde_json::Value,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<StreamEvent>> {
        if route.transport != Transport::Websocket {
            bail!(
                "{} {} is not a WebSocket route",
                route.method.as_str(),
                route.path
            );
        }
        if !route.matches_concrete_path(concrete_path) {
            bail!(
                "concrete path {concrete_path} does not match contract template {}",
                route.path
            );
        }
        Ok(subscribe_with_auth(
            &self.base_url,
            concrete_path,
            root,
            self.auth_token.clone(),
        ))
    }

    /// `GET /health`: true iff the server answered 200.
    pub async fn health(&self) -> Result<bool> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::HEALTH))
            .send()
            .await
            .context("health request")?;
        if !response.status().is_success() {
            return Ok(false);
        }
        let health: HealthResponse = response.json().await.context("decode health response")?;
        Ok(health.status == "ok")
    }

    /// `GET /rpc/projects`.
    pub async fn list_projects(&self) -> Result<Vec<Project>> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::PROJECTS))
            .send()
            .await
            .context("projects request")?;
        if !response.status().is_success() {
            bail!("projects request failed: {}", response.status());
        }
        let envelope: ProjectsEnvelope =
            response.json().await.context("decode projects envelope")?;
        Ok(envelope.projects)
    }

    /// `GET /rpc/projects/:project_id`: fetch one project while preserving
    /// the backend-owned regular/general distinction.
    pub async fn get_project(&self, project_id: ProjectId) -> Result<Project> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::project(project_id)))
            .send()
            .await
            .context("project request")?;
        if !response.status().is_success() {
            bail!("project request failed: {}", response.status());
        }
        let envelope: ProjectEnvelope = response.json().await.context("decode project envelope")?;
        Ok(envelope.into())
    }

    /// `POST /rpc/projects/:project_id/badge-color`: set or clear the
    /// project identity color and return the updated project.
    pub async fn set_project_badge_color(
        &self,
        project_id: ProjectId,
        badge_color: Option<String>,
    ) -> Result<Project> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::project_badge_color(project_id)
            ))
            .json(&SetProjectBadgeColorRequest { badge_color })
            .send()
            .await
            .context("set project badge color request")?;
        if !response.status().is_success() {
            bail!("set project badge color failed: {}", response.status());
        }
        let envelope: ProjectEnvelope = response
            .json()
            .await
            .context("decode project badge color envelope")?;
        Ok(envelope.into())
    }

    /// `POST /rpc/projects/general`: ensure the hidden General project that
    /// backs scratch chats exists, returning it.
    pub async fn ensure_general_project(&self) -> Result<Project> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, paths::GENERAL_PROJECT))
            .send()
            .await
            .context("ensure general project request")?;
        if !response.status().is_success() {
            bail!("ensure general project failed: {}", response.status());
        }
        let envelope: ProjectEnvelope = response.json().await.context("decode project envelope")?;
        Ok(envelope.into())
    }

    /// `POST /rpc/projects/ensure`: resolve a folder into the idempotent
    /// backend project record used by the project switcher.
    pub async fn ensure_project(&self, git_repo_path: impl Into<String>) -> Result<Project> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, paths::ENSURE_PROJECT))
            .json(&EnsureProjectRequest {
                name: None,
                git_repo_path: git_repo_path.into(),
            })
            .send()
            .await
            .context("ensure project request")?;
        if !response.status().is_success() {
            bail!("ensure project failed: {}", response.status());
        }
        let envelope: ProjectEnvelope = response.json().await.context("decode project envelope")?;
        Ok(envelope.into())
    }

    pub async fn project_tree(
        &self,
        project_id: ProjectId,
    ) -> Result<server_contract::TreeResponse> {
        self.http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::project_tree(project_id)
            ))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
            .context("decode project tree")
    }

    pub fn subscribe_project_tree(
        &self,
        project_id: ProjectId,
    ) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        crate::tree_events::subscribe(
            &self.base_url,
            &paths::project_tree_events(project_id),
            self.auth_token.clone(),
        )
    }

    pub async fn list_attached_workspace_entries(
        &self,
        root: &str,
        recursive: bool,
    ) -> Result<ProjectEntriesEnvelope> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::workspace_entries()))
            .query(&server_contract::WorkspaceEntriesQuery {
                abs_path: root.into(),
                relative_path: None,
                recursive,
                detail: Some("full".into()),
            })
            .send()
            .await
            .context("workspace directory request")?;
        if !response.status().is_success() {
            bail!("workspace directory failed: {}", response.status());
        }
        response.json().await.context("decode workspace directory")
    }

    pub async fn read_attached_workspace_file(
        &self,
        root: &str,
        relative_path: &str,
    ) -> Result<ProjectFileEnvelope> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::workspace_file()))
            .query(&server_contract::WorkspaceFileQuery {
                abs_path: root.into(),
                relative_path: relative_path.into(),
            })
            .send()
            .await
            .context("workspace text request")?;
        if !response.status().is_success() {
            bail!("workspace text failed: {}", response.status());
        }
        response.json().await.context("decode workspace text")
    }

    pub async fn write_attached_workspace_file(
        &self,
        root: &str,
        request: &WriteProjectFileRequest,
    ) -> Result<ProjectFileEnvelope> {
        let response = self.http.put(format!("{}{}", self.base_url, paths::workspace_file()))
            .json(&serde_json::json!({"abs_path": root, "relative_path": request.relative_path, "content": request.content, "expected_revision": request.expected_revision}))
            .send().await.context("save workspace text request")?;
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            bail!("save workspace text failed: {status}: {detail}");
        }
        response.json().await.context("decode saved workspace text")
    }

    pub fn subscribe_attached_workspace_files(
        &self,
        root: &str,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Option<String>> {
        let mut url = reqwest::Url::parse(&format!(
            "{}{}",
            self.base_url,
            paths::workspace_file_events()
        ))
        .expect("valid backend URL");
        url.query_pairs_mut().append_pair("abs_path", root);
        crate::workspace_events::subscribe(url.as_str(), self.auth_token.clone())
    }

    pub async fn list_project_entries(
        &self,
        project_id: ProjectId,
        query: &ProjectEntriesQuery,
    ) -> Result<ProjectEntriesEnvelope> {
        self.list_workspace_entries(WorkspaceScope::Project(project_id), query)
            .await
    }

    pub async fn list_workspace_entries(
        &self,
        scope: WorkspaceScope,
        query: &ProjectEntriesQuery,
    ) -> Result<ProjectEntriesEnvelope> {
        let request = self
            .http
            .get(format!("{}{}", self.base_url, scope.entries_path()));
        let response = match scope {
            WorkspaceScope::Project(_) => request.query(query),
            WorkspaceScope::Run(_) => request.query(&TaskRunEntriesQuery {
                relative_path: query.relative_path.clone(),
                recursive: query.recursive,
                detail: query.detail.clone(),
            }),
        }
        .send()
        .await
        .context("workspace entries request")?;
        if !response.status().is_success() {
            bail!("workspace entries failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode workspace entries envelope")
    }

    /// Resolve a batch of path-shaped conversation references against a
    /// project or task scope. Only filesystem hits carry targets.
    pub async fn probe_workspace_paths(
        &self,
        scope: PathProbeScope,
        paths_to_probe: Vec<String>,
    ) -> Result<PathProbeBatchResponse> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, scope.probe_path()))
            .json(&PathProbeRequest {
                paths: paths_to_probe,
            })
            .send()
            .await
            .context("workspace path probe request")?;
        if !response.status().is_success() {
            bail!("workspace path probe failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode workspace path probe response")
    }

    pub async fn read_workspace_file(
        &self,
        scope: WorkspaceScope,
        relative_path: impl Into<String>,
    ) -> Result<ProjectFileEnvelope> {
        let relative_path = relative_path.into();
        let request = self
            .http
            .get(format!("{}{}", self.base_url, scope.file_path()));
        let response = match scope {
            WorkspaceScope::Project(_) => request.query(&ProjectFileQuery {
                relative_path: relative_path.clone(),
            }),
            WorkspaceScope::Run(_) => request.query(&TaskRunFileQuery {
                relative_path: relative_path.clone(),
            }),
        }
        .send()
        .await
        .context("workspace file request")?;
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            bail!("workspace file failed: {status}: {detail}");
        }
        match scope {
            WorkspaceScope::Project(_) => response
                .json()
                .await
                .context("decode project file envelope"),
            WorkspaceScope::Run(_) => response
                .json::<TaskRunFileEnvelope>()
                .await
                .context("decode task-run file envelope")
                .map(project_envelope_from_run),
        }
    }

    /// Write a text file in its scope, preserving the expected content revision.
    pub async fn resolve_workspace_file(
        &self,
        scope: WorkspaceScope,
        name: &str,
    ) -> Result<server_contract::ResolveFileResponse> {
        let path = match scope {
            WorkspaceScope::Project(id) => format!("/rpc/projects/{id}/resolve-file"),
            WorkspaceScope::Run(id) => format!("/rpc/task-runs/{id}/resolve-file"),
        };
        let response = self
            .http
            .get(format!("{}{path}", self.base_url))
            .query(&[("name", name)])
            .send()
            .await
            .context("resolve workspace file")?;
        if !response.status().is_success() {
            bail!("resolve workspace file failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode resolved workspace file")
    }

    pub async fn write_workspace_file(
        &self,
        scope: WorkspaceScope,
        request: &WriteProjectFileRequest,
    ) -> Result<ProjectFileEnvelope> {
        match scope {
            WorkspaceScope::Project(project_id) => {
                self.write_project_file(project_id, request).await
            }
            WorkspaceScope::Run(run_id) => {
                let response = self
                    .http
                    .put(format!("{}{}", self.base_url, paths::run_file(run_id)))
                    .json(request)
                    .send()
                    .await
                    .context("write task-run file request")?;
                if !response.status().is_success() {
                    let status = response.status();
                    let detail = response.text().await.unwrap_or_default();
                    bail!("write task-run file failed: {status}: {detail}");
                }
                response
                    .json::<TaskRunFileEnvelope>()
                    .await
                    .context("decode written task-run file")
                    .map(project_envelope_from_run)
            }
        }
    }

    pub async fn write_project_file(
        &self,
        project_id: ProjectId,
        request: &WriteProjectFileRequest,
    ) -> Result<ProjectFileEnvelope> {
        let response = self
            .http
            .put(format!(
                "{}{}",
                self.base_url,
                paths::project_file(project_id)
            ))
            .json(request)
            .send()
            .await
            .context("write project file request")?;
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            bail!("write project file failed: {status}: {detail}");
        }
        response.json().await.context("decode written project file")
    }

    /// Upload a binary file with the exact multipart field names consumed by
    /// the original project endpoint (`relative_path`, `file`).
    pub async fn upload_project_binary_file(
        &self,
        project_id: ProjectId,
        upload: &WriteBinaryFileMultipart,
    ) -> Result<WriteBinaryFileResponse> {
        let file_name = upload
            .relative_path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("file")
            .to_string();
        let form = reqwest::multipart::Form::new()
            .text("relative_path", upload.relative_path.clone())
            .part(
                "file",
                reqwest::multipart::Part::bytes(upload.file.clone()).file_name(file_name),
            );
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::project_binary_file(project_id)
            ))
            .multipart(form)
            .send()
            .await
            .context("upload project binary file request")?;
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            bail!("upload project binary file failed: {status}: {detail}");
        }
        response
            .json()
            .await
            .context("decode uploaded project binary file")
    }

    pub async fn delete_project_file(
        &self,
        project_id: ProjectId,
        relative_path: impl Into<String>,
    ) -> Result<DeleteProjectFileResponse> {
        let response = self
            .http
            .delete(format!(
                "{}{}",
                self.base_url,
                paths::project_file(project_id)
            ))
            .query(&ProjectFileQuery {
                relative_path: relative_path.into(),
            })
            .send()
            .await
            .context("delete project file request")?;
        if !response.status().is_success() {
            bail!("delete project file failed: {}", response.status());
        }
        response.json().await.context("decode deleted project file")
    }

    pub async fn create_project_directory(
        &self,
        project_id: ProjectId,
        request: &CreateDirectoryRequest,
    ) -> Result<CreateDirectoryResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::project_directory(project_id)
            ))
            .json(request)
            .send()
            .await
            .context("create project directory request")?;
        if !response.status().is_success() {
            bail!("create project directory failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode created project directory")
    }

    /// Parse, index and materialize one cbase document. Generation and
    /// cancellation ownership stay with the caller so stale pages can be
    /// rejected before they reach the view model.
    pub async fn query_cbase(
        &self,
        project_id: ProjectId,
        request: &CbaseQueryRequest,
    ) -> Result<CbaseDocument> {
        self.json_response(
            self.http
                .post(format!(
                    "{}{}",
                    self.base_url,
                    paths::project_cbase_query(project_id)
                ))
                .json(request),
            "query cbase",
        )
        .await
    }

    /// Persist a UI-driven definition change and return both serialized source
    /// and the freshly materialized document from the server.
    pub async fn persist_cbase(
        &self,
        project_id: ProjectId,
        request: &server_contract::PersistInput,
    ) -> Result<CbasePersistResponse> {
        self.json_response(
            self.http
                .post(format!(
                    "{}{}",
                    self.base_url,
                    paths::project_cbase_persist(project_id)
                ))
                .json(request),
            "persist cbase",
        )
        .await
    }

    /// Rewrite one row's frontmatter property. A files-channel repo event is
    /// the authoritative refresh signal, so the response intentionally has no
    /// payload.
    pub async fn set_cbase_property(
        &self,
        project_id: ProjectId,
        request: &SetPropertyRequest,
    ) -> Result<()> {
        self.empty_response(
            self.http
                .post(format!(
                    "{}{}",
                    self.base_url,
                    paths::project_cbase_set_property(project_id)
                ))
                .json(request),
            "set cbase property",
        )
        .await
    }

    pub async fn rename_project_entry(
        &self,
        project_id: ProjectId,
        request: &RenameEntryRequest,
    ) -> Result<RenameEntryResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::project_rename(project_id)
            ))
            .json(request)
            .send()
            .await
            .context("rename project entry request")?;
        if !response.status().is_success() {
            bail!("rename project entry failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode renamed project entry")
    }

    pub async fn copy_project_entry(
        &self,
        project_id: ProjectId,
        request: &CopyEntryRequest,
    ) -> Result<CopyEntryResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::project_copy(project_id)
            ))
            .json(request)
            .send()
            .await
            .context("copy project entry request")?;
        if !response.status().is_success() {
            bail!("copy project entry failed: {}", response.status());
        }
        response.json().await.context("decode copied project entry")
    }

    pub async fn list_workspace_media(
        &self,
        scope: WorkspaceScope,
        query: &MediaQuery,
    ) -> Result<MediaEnvelope> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, scope.media_path()))
            .query(query)
            .send()
            .await
            .context("workspace media request")?;
        if !response.status().is_success() {
            bail!("workspace media failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode workspace media envelope")
    }

    /// Read an exact binary resource through the same validated project/run
    /// endpoint used by the desktop image and video viewers.
    pub async fn read_workspace_binary(
        &self,
        scope: WorkspaceScope,
        relative_path: &str,
    ) -> Result<Vec<u8>> {
        let git_scope = match scope {
            WorkspaceScope::Project(project_id) => GitScope::Project(project_id),
            WorkspaceScope::Run(run_id) => GitScope::Run(run_id),
        };
        let url = scoped_binary_file_url(&self.base_url, git_scope, relative_path)?;
        let response = self
            .http
            .get(url)
            .send()
            .await
            .context("workspace binary request")?;
        if !response.status().is_success() {
            bail!("workspace binary failed: {}", response.status());
        }
        Ok(response
            .bytes()
            .await
            .context("read workspace binary body")?
            .to_vec())
    }

    pub async fn reveal_workspace_file(
        &self,
        scope: WorkspaceScope,
        relative_path: impl Into<String>,
    ) -> Result<()> {
        let relative_path = relative_path.into();
        let (path, body) = match scope {
            WorkspaceScope::Project(project_id) => (
                paths::project_reveal(project_id),
                serde_json::to_value(RevealInFinderRequest { relative_path })?,
            ),
            WorkspaceScope::Run(run_id) => (
                paths::run_reveal(run_id),
                serde_json::to_value(TaskRunRevealRequest { relative_path })?,
            ),
        };
        let response = self
            .http
            .post(format!("{}{}", self.base_url, path))
            .json(&body)
            .send()
            .await
            .context("reveal workspace file request")?;
        if !response.status().is_success() {
            bail!("reveal workspace file failed: {}", response.status());
        }
        Ok(())
    }

    pub async fn resolve_run_absolute_path(
        &self,
        run_id: RunId,
        relative_path: impl Into<String>,
    ) -> Result<String> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::run_absolute_path(run_id)
            ))
            .query(&TaskRunFileQuery {
                relative_path: relative_path.into(),
            })
            .send()
            .await
            .context("resolve task-run absolute path request")?;
        if !response.status().is_success() {
            bail!(
                "resolve task-run absolute path failed: {}",
                response.status()
            );
        }
        response
            .json::<TaskRunAbsolutePathResponse>()
            .await
            .context("decode task-run absolute path")
            .map(|response| response.absolute_path)
    }

    pub async fn search_project(
        &self,
        project_id: ProjectId,
        query: &ProjectSearchQuery,
    ) -> Result<ProjectSearchResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::project_search(project_id)
            ))
            .query(query)
            .send()
            .await
            .context("project search request")?;
        if !response.status().is_success() {
            bail!("project search failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode project search response")
    }

    /// Local and remote branch metadata for the project's main checkout.
    pub async fn list_project_git_branches(
        &self,
        project_id: ProjectId,
    ) -> Result<BranchListResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::project_git_branches(project_id)
            ))
            .send()
            .await
            .context("project git branches request")?;
        if !response.status().is_success() {
            bail!("project git branches failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode project git branches response")
    }

    /// Initialize a non-Git project and return its initial branch, matching the
    /// original renderer's opt-in repository setup action.
    pub async fn init_project_git(&self, project_id: ProjectId) -> Result<CurrentBranchResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::project_git_init(project_id)
            ))
            .send()
            .await
            .context("project git init request")?;
        if !response.status().is_success() {
            bail!("project git init failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode project git init response")
    }

    /// Renderer-ready status for either the canonical checkout or an exact run
    /// worktree. The server remains authoritative for ahead/behind and status
    /// classification.
    pub async fn git_status(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, scope.path("status"))),
            "git status",
        )
        .await
    }

    pub async fn git_decorated_tree(&self, scope: GitScope) -> Result<DecoratedTreeResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, scope.path("decorated-tree"))),
            "git decorated tree",
        )
        .await
    }

    pub async fn git_branches(&self, scope: GitScope) -> Result<BranchListResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, scope.path("branches"))),
            "git branches",
        )
        .await
    }

    pub async fn git_current_branch(&self, scope: GitScope) -> Result<CurrentBranchResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, scope.path("branch"))),
            "git current branch",
        )
        .await
    }

    pub async fn git_stage(
        &self,
        scope: GitScope,
        paths_to_stage: Vec<String>,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, scope.path("stage")))
                .json(&StageRequest {
                    paths: paths_to_stage,
                }),
            "git stage",
        )
        .await
    }

    pub async fn git_unstage(
        &self,
        scope: GitScope,
        paths_to_unstage: Vec<String>,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, scope.path("unstage")))
                .json(&UnstageRequest {
                    paths: paths_to_unstage,
                }),
            "git unstage",
        )
        .await
    }

    pub async fn git_commit(
        &self,
        scope: GitScope,
        message: impl Into<String>,
    ) -> Result<CommitResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, scope.path("commit")))
                    .json(&CommitRequest {
                        message: message.into(),
                    }),
            ),
            "git commit",
        )
        .await
    }

    pub async fn git_diff(
        &self,
        scope: GitScope,
        query: &DiffQuery,
    ) -> Result<WorkingDiffResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, scope.path("diff")))
                .query(query),
            "git diff",
        )
        .await
    }

    pub async fn git_push(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.git_status_action(scope, "push", "git push").await
    }

    pub async fn git_pull(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.git_status_action(scope, "pull", "git pull").await
    }

    pub async fn git_discard_all(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.git_status_action(scope, "discard", "git discard")
            .await
    }

    async fn git_status_action(
        &self,
        scope: GitScope,
        operation: &'static str,
        label: &'static str,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, scope.path(operation))),
            ),
            label,
        )
        .await
    }

    pub async fn git_discard_files(
        &self,
        scope: GitScope,
        paths_to_discard: Vec<String>,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, scope.path("discard-files")))
                    .json(&DiscardFilesRequest {
                        paths: paths_to_discard,
                    }),
            ),
            "git discard files",
        )
        .await
    }

    pub async fn start_execution_session(
        &self,
        request: &server_contract::StartExecutionSessionRequest,
    ) -> Result<server_contract::StartExecutionSessionResponse> {
        self.session_json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::EXECUTIONS_CLAUDE))
                    .json(request),
            ),
            "start execution session",
        )
        .await
    }

    pub async fn create_task_run(
        &self,
        request: &server_contract::CreateTaskRunRequest,
    ) -> Result<server_contract::TaskRunEnvelope> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::TASK_RUNS))
                .json(request),
            "create task run",
        )
        .await
    }

    pub async fn update_task_run_git(
        &self,
        run_id: RunId,
        request: &server_contract::UpdateGitRequest,
    ) -> Result<server_contract::TaskRunEnvelope> {
        self.json_response(
            self.http
                .patch(format!(
                    "{}{}",
                    self.base_url,
                    paths::run_git_metadata(run_id)
                ))
                .json(request),
            "update task run git",
        )
        .await
    }

    pub async fn start_execution_process(
        &self,
        run_id: RunId,
        request: &server_contract::StartExecutionProcessRequest,
    ) -> Result<server_contract::ExecutionEnvelope> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!(
                        "{}{}",
                        self.base_url,
                        paths::run_executions(run_id)
                    ))
                    .json(request),
            ),
            "start execution process",
        )
        .await
    }

    pub async fn update_execution_status(
        &self,
        run_id: RunId,
        request: &server_contract::UpdateStatusRequest,
    ) -> Result<server_contract::ExecutionEnvelope> {
        self.json_response(
            self.http
                .patch(format!("{}{}", self.base_url, paths::run_status(run_id)))
                .json(request),
            "update execution status",
        )
        .await
    }

    pub async fn task_run_logs(
        &self,
        run_id: RunId,
    ) -> Result<server_contract::TaskRunLogsResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::run_logs(run_id))),
            "task run logs",
        )
        .await
    }

    pub async fn append_task_run_logs(
        &self,
        run_id: RunId,
        request: &server_contract::AppendLogsRequest,
    ) -> Result<()> {
        self.empty_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::run_logs(run_id)))
                .json(request),
            "append task run logs",
        )
        .await
    }

    pub async fn task_transcript(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::TaskTranscriptResponse> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::task_transcript(task_id)
            )),
            "task transcript",
        )
        .await
    }

    pub async fn list_task_runs(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::TaskRunsResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::task_runs(task_id))),
            "task runs",
        )
        .await
    }

    pub async fn latest_active_run(
        &self,
        project_id: ProjectId,
    ) -> Result<server_contract::TaskRunWithTaskResponse> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::project_active_run(project_id)
            )),
            "latest active run",
        )
        .await
    }

    pub async fn task_run_branches(
        &self,
        run_id: RunId,
    ) -> Result<server_contract::TaskRunBranchListResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::run_branches(run_id))),
            "task run branches",
        )
        .await
    }

    pub async fn list_task_images(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::ImageListResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::task_images(task_id))),
            "task images",
        )
        .await
    }

    pub async fn task_diff(&self, task_id: TaskId) -> Result<TaskDiffResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::task_diff(task_id))),
            "task diff",
        )
        .await
    }

    pub async fn merge_task(
        &self,
        task_id: TaskId,
        request: &MergeTaskRunRequest,
    ) -> Result<MergeTaskRunResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::task_merge(task_id)))
                    .json(request),
            ),
            "task merge",
        )
        .await
    }

    pub async fn merge_run(
        &self,
        run_id: server_contract::RunId,
        request: &MergeTaskRunRequest,
    ) -> Result<MergeTaskRunResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::run_merge(run_id)))
                    .json(request),
            ),
            "run merge",
        )
        .await
    }

    pub async fn rebase_task(
        &self,
        task_id: TaskId,
        request: &RebaseTaskRunRequest,
    ) -> Result<RebaseTaskRunResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::task_rebase(task_id)))
                    .json(request),
            ),
            "task rebase",
        )
        .await
    }

    pub async fn rebase_run(
        &self,
        run_id: server_contract::RunId,
        request: &RebaseTaskRunRequest,
    ) -> Result<RebaseTaskRunResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::run_rebase(run_id)))
                    .json(request),
            ),
            "run rebase",
        )
        .await
    }

    pub async fn run_branch_status(
        &self,
        run_id: server_contract::RunId,
    ) -> Result<BranchStatusResponse> {
        self.json_response(
            self.http.get(format!(
                "{}{}",
                self.base_url,
                paths::run_branch_status(run_id)
            )),
            "run branch status",
        )
        .await
    }

    pub async fn abort_run_conflicts(&self, run_id: server_contract::RunId) -> Result<()> {
        self.empty_response(
            git_paced(self.http.post(format!(
                "{}{}",
                self.base_url,
                paths::run_abort_conflicts(run_id)
            ))),
            "abort run conflicts",
        )
        .await
    }

    pub async fn list_task_merges(&self, task_id: TaskId) -> Result<MergeListResponse> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::task_merges(task_id))),
            "task merge history",
        )
        .await
    }

    pub async fn create_merge_record(&self, request: &CreateMergeRequest) -> Result<MergeEnvelope> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::MERGES))
                .json(request),
            "create merge record",
        )
        .await
    }

    pub async fn update_merge_status(
        &self,
        merge_id: MergeId,
        request: &UpdateMergeStatusRequest,
    ) -> Result<MergeEnvelope> {
        self.json_response(
            self.http
                .patch(format!(
                    "{}{}",
                    self.base_url,
                    paths::merge_status(merge_id)
                ))
                .json(request),
            "update merge status",
        )
        .await
    }

    pub async fn revert_merge(&self, merge_id: MergeId) -> Result<MergeEnvelope> {
        self.json_response(
            self.http.post(format!(
                "{}{}",
                self.base_url,
                paths::merge_revert(merge_id)
            )),
            "revert merge",
        )
        .await
    }

    pub async fn list_skills(&self, workspace_path: Option<String>) -> Result<SkillsEnvelope> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::SKILLS))
            .query(&server_contract::ListSkillsQuery { workspace_path })
            .send()
            .await
            .context("skills request")?;
        if !response.status().is_success() {
            bail!("skills request failed: {}", response.status());
        }
        response.json().await.context("decode skills envelope")
    }

    pub async fn upload_image(&self, upload: &ImageUploadMultipart) -> Result<ImageEnvelope> {
        self.upload_image_at(paths::IMAGES_UPLOAD.to_string(), upload)
            .await
    }

    pub async fn image_metadata(&self, path: impl Into<String>) -> Result<ImageMetadataResponse> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::IMAGES_METADATA))
            .query(&MetadataQuery { path: path.into() })
            .send()
            .await
            .context("image metadata request")?;
        if !response.status().is_success() {
            bail!("image metadata request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode image metadata response")
    }

    pub async fn upload_task_image(
        &self,
        task_id: TaskId,
        upload: &ImageUploadMultipart,
    ) -> Result<ImageEnvelope> {
        self.upload_image_at(paths::task_image_upload(task_id), upload)
            .await
    }

    pub async fn upload_run_image(
        &self,
        run_id: server_contract::RunId,
        upload: &ImageUploadMultipart,
    ) -> Result<ImageEnvelope> {
        self.upload_image_at(paths::run_image_upload(run_id), upload)
            .await
    }

    async fn upload_image_at(
        &self,
        path: String,
        upload: &ImageUploadMultipart,
    ) -> Result<ImageEnvelope> {
        let mut part = reqwest::multipart::Part::bytes(upload.bytes.clone())
            .file_name(upload.file_name.clone());
        if let Some(mime_type) = &upload.mime_type {
            part = part
                .mime_str(mime_type)
                .context("invalid image MIME type")?;
        }
        let response = self
            .http
            .post(format!("{}{}", self.base_url, path))
            .multipart(reqwest::multipart::Form::new().part("image", part))
            .send()
            .await
            .context("image upload request")?;
        if !response.status().is_success() {
            bail!("image upload failed: {}", response.status());
        }
        response.json().await.context("decode image envelope")
    }

    pub async fn delete_image(&self, image_id: uuid::Uuid) -> Result<()> {
        let response = self
            .http
            .delete(format!("{}{}", self.base_url, paths::image(image_id)))
            .send()
            .await
            .context("delete image request")?;
        if !response.status().is_success() {
            bail!("delete image failed: {}", response.status());
        }
        Ok(())
    }

    /// Load the exact stored image bytes without decoding or re-encoding.
    /// The GPUI resource path normally consumes the proxy URL directly; this
    /// typed form is used by headless/native consumers and contract fixtures.
    pub async fn image_file(&self, image_id: uuid::Uuid) -> Result<server_contract::BinaryBody> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::image_file(image_id)))
            .send()
            .await
            .context("image file request")?;
        if !response.status().is_success() {
            bail!("image file request failed: {}", response.status());
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let content_length = response.content_length();
        let bytes = response
            .bytes()
            .await
            .context("read image file response")?
            .to_vec();
        Ok(server_contract::BinaryBody {
            content_type,
            content_length,
            bytes,
        })
    }

    /// `POST /rpc/tasks`.
    pub async fn create_task(&self, body: &CreateTaskRequest) -> Result<Task> {
        let envelope: TaskEnvelope = self
            .session_json_response(
                self.http
                    .post(format!("{}{}", self.base_url, paths::TASKS))
                    .json(body),
                "create task",
            )
            .await?;
        Ok(envelope.task)
    }

    /// `DELETE /rpc/tasks/:id` removes the exact task selected by the caller.
    pub async fn delete_task(&self, task_id: server_contract::TaskId) -> Result<()> {
        let response = git_paced(self.http.delete(format!(
            "{}{}",
            self.base_url,
            paths::task(task_id)
        )))
        .send()
        .await
        .context("delete task request")?;
        if !response.status().is_success() {
            bail!("delete task failed: {}", response.status());
        }
        Ok(())
    }

    /// `POST /rpc/tasks/reorder` persists the complete typed task ordering.
    pub async fn reorder_tasks(&self, body: &ReorderTasksRequest) -> Result<()> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, paths::TASKS_REORDER))
            .json(body)
            .send()
            .await
            .context("reorder tasks request")?;
        if !response.status().is_success() {
            bail!("reorder tasks failed: {}", response.status());
        }
        Ok(())
    }

    /// `POST /rpc/tasks/:id/messages`: send a prompt to a task, provisioning
    /// a run and starting the executor. Returns the ids of the started
    /// execution, notably `task_run_id` for the log stream.
    pub async fn send_task_message(
        &self,
        task_id: server_contract::TaskId,
        body: &SendTaskMessageRequest,
    ) -> Result<StartedExecution> {
        self.session_json_response(
            git_paced(
                self.http
                    .post(format!(
                        "{}{}",
                        self.base_url,
                        paths::task_messages(task_id)
                    ))
                    .json(body),
            ),
            "send task message",
        )
        .await
    }

    /// `GET /rpc/tasks/:id/last-message`: fetch only the most recent user and
    /// assistant texts used by hover and command-palette previews.
    pub async fn task_last_message(
        &self,
        task_id: server_contract::TaskId,
    ) -> Result<TaskLastMessageResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::task_last_message(task_id)
            ))
            .send()
            .await
            .context("task last-message request")?;
        if !response.status().is_success() {
            bail!("task last-message request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode task last-message response")
    }

    /// List a task's user-authored conversation turns, newest first.
    pub async fn task_exchange_turns(
        &self,
        task_id: server_contract::TaskId,
    ) -> Result<TaskExchangeTurnsResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::task_exchanges(task_id)
            ))
            .send()
            .await
            .context("task exchanges request")?;
        if !response.status().is_success() {
            bail!("task exchanges request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode task exchanges response")
    }

    /// Fetch the full prompt/reply pair for one task session.
    pub async fn task_session_exchange(
        &self,
        task_id: server_contract::TaskId,
        session_id: uuid::Uuid,
    ) -> Result<TaskLastMessageResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::task_session_exchange(task_id, session_id)
            ))
            .send()
            .await
            .context("task session exchange request")?;
        if !response.status().is_success() {
            bail!(
                "task session exchange request failed: {}",
                response.status()
            );
        }
        response
            .json()
            .await
            .context("decode task session exchange response")
    }

    /// `GET /rpc/tasks/:id/context-refs`: fetch the materialized provenance
    /// edges used by fork/delegation context and its conversation boundary.
    pub async fn task_context_refs(
        &self,
        task_id: server_contract::TaskId,
    ) -> Result<TaskContextRefsEnvelope> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::task_context_refs(task_id)
            ))
            .send()
            .await
            .context("task context-refs request")?;
        if !response.status().is_success() {
            bail!("task context-refs request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode task context-refs response")
    }

    /// `GET /rpc/tasks/:id/referenced-by`: fetch materialized reverse
    /// provenance edges for the session references popover.
    pub async fn task_referenced_by(
        &self,
        task_id: server_contract::TaskId,
    ) -> Result<TaskContextRefsEnvelope> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::task_referenced_by(task_id)
            ))
            .send()
            .await
            .context("task referenced-by request")?;
        if !response.status().is_success() {
            bail!("task referenced-by request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode task referenced-by response")
    }

    /// `GET /rpc/tasks/:id/pending-question`: fetch the approval an awaiting
    /// task is blocked on, if any.
    pub async fn task_pending_question(
        &self,
        task_id: server_contract::TaskId,
    ) -> Result<server_contract::TaskPendingQuestionResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::task_pending_question(task_id)
            ))
            .send()
            .await
            .context("task pending-question request")?;
        if !response.status().is_success() {
            bail!(
                "task pending-question request failed: {}",
                response.status()
            );
        }
        response
            .json()
            .await
            .context("decode task pending-question response")
    }

    /// `GET /rpc/approvals`: list all currently pending approvals.
    pub async fn list_approvals(&self) -> Result<ApprovalsListResponse> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::APPROVALS))
            .send()
            .await
            .context("approvals request")?;
        if !response.status().is_success() {
            bail!("approvals request failed: {}", response.status());
        }
        response.json().await.context("decode approvals response")
    }

    /// `POST /rpc/approvals`: create the durable server-owned approval row.
    pub async fn create_approval(&self, body: &CreateApprovalRequest) -> Result<ApprovalRequest> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, paths::APPROVALS))
            .json(body)
            .send()
            .await
            .context("create approval request")?;
        if !response.status().is_success() {
            bail!("create approval failed: {}", response.status());
        }
        response.json().await.context("decode approval request")
    }

    /// `GET /rpc/approvals/:id`: fetch the request and its terminal/pending status.
    pub async fn get_approval(&self, approval_id: &str) -> Result<ApprovalDetailResponse> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::approval(approval_id)))
            .send()
            .await
            .context("approval detail request")?;
        if !response.status().is_success() {
            bail!("approval detail request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode approval detail response")
    }

    /// Resolve an AskUserQuestion, MCP decision, or guarded tool request using
    /// the shared approval command. The server applies actor/self-approval
    /// governance and returns the durable status written to the stream.
    pub async fn respond_approval(
        &self,
        approval_id: &str,
        body: &server_contract::ApprovalResponse,
    ) -> Result<server_contract::ApprovalStatusResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::approval_respond(approval_id)
            ))
            .json(body)
            .send()
            .await
            .context("approval response request")?;
        if !response.status().is_success() {
            bail!("approval response failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode approval response status")
    }

    /// `POST /rpc/tasks/:id/fork`: continue from the task's latest finished
    /// run. `workspace: None` serializes as `{}`, matching scratch chats.
    pub async fn fork_task_latest(
        &self,
        task_id: server_contract::TaskId,
        workspace: Option<server_contract::ForkWorkspace>,
    ) -> Result<server_contract::ForkResponse> {
        self.session_json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::task_fork(task_id)))
                    .json(&server_contract::ForkRequest { workspace }),
            ),
            "fork latest task",
        )
        .await
    }

    /// `POST /rpc/task-runs/:id/fork`: branch the conversation at the exact
    /// run that produced the message action the user selected.
    pub async fn fork_task_run(
        &self,
        run_id: server_contract::RunId,
        workspace: Option<server_contract::ForkWorkspace>,
    ) -> Result<server_contract::ForkResponse> {
        self.session_json_response(
            git_paced(
                self.http
                    .post(format!("{}{}", self.base_url, paths::run_fork(run_id)))
                    .json(&server_contract::ForkRequest { workspace }),
            ),
            "fork task run",
        )
        .await
    }

    /// `GET /rpc/task-runs/:id/with-task`: resolve a run deep link to its
    /// owning task and project in one authoritative lookup.
    pub async fn get_task_run_with_task(
        &self,
        run_id: server_contract::RunId,
    ) -> Result<server_contract::TaskRunTaskProjectResponse> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::run_with_task(run_id)))
            .send()
            .await
            .context("task run with task request")?;
        if !response.status().is_success() {
            bail!("task run with task request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode task run with task response")
    }

    /// `POST /rpc/tasks/:id/delegate`: create a child task attributed to the
    /// delegating task. The server owns barrier/wakeup semantics; the client
    /// retains the returned child identity for navigation and attribution.
    pub async fn delegate_task(
        &self,
        task_id: server_contract::TaskId,
        prompt: impl Into<String>,
    ) -> Result<server_contract::DelegateResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::task_delegate(task_id)
            ))
            .json(&server_contract::DelegateRequest {
                prompt: prompt.into(),
            })
            .send()
            .await
            .context("delegate task request")?;
        if !response.status().is_success() {
            bail!("delegate task request failed: {}", response.status());
        }
        response
            .json()
            .await
            .context("decode delegate task response")
    }

    /// Resolve the latest run recorded for an external Claude/Codex/Pi
    /// session identifier. This is the hook/CLI attach bridge used to dedupe
    /// executor session discovery.
    pub async fn find_task_run_by_session(
        &self,
        session_id: &str,
    ) -> Result<server_contract::TaskRunIdBySessionResponse> {
        let response = self
            .http
            .get(format!(
                "{}{}",
                self.base_url,
                paths::run_by_session(session_id)
            ))
            .send()
            .await
            .context("find task run by session request")?;
        if !response.status().is_success() {
            bail!(
                "find task run by session request failed: {}",
                response.status()
            );
        }
        response
            .json()
            .await
            .context("decode task run id by session response")
    }

    /// Persist that the run worktree has been cleaned. This terminal fact is
    /// what disables further composer and filesystem mutations on the run.
    pub async fn mark_worktree_deleted(&self, run_id: server_contract::RunId) -> Result<()> {
        let response = self
            .http
            .patch(format!(
                "{}{}",
                self.base_url,
                paths::run_worktree_deleted(run_id)
            ))
            .send()
            .await
            .context("mark worktree deleted request")?;
        if !response.status().is_success() {
            bail!("mark worktree deleted failed: {}", response.status());
        }
        Ok(())
    }

    /// `PATCH /rpc/tasks/:id/status`: update the persisted task state used by
    /// archive (`cancelled`) and restore (`pending`).
    pub async fn update_task_status(
        &self,
        task_id: server_contract::TaskId,
        status: server_contract::TaskStatus,
    ) -> Result<Task> {
        let response = self
            .http
            .patch(format!("{}{}", self.base_url, paths::task_status(task_id)))
            .json(&server_contract::UpdateTaskStatusRequest { status })
            .send()
            .await
            .context("update task status request")?;
        if !response.status().is_success() {
            bail!("update task status failed: {}", response.status());
        }
        let envelope: TaskEnvelope = response
            .json()
            .await
            .context("decode updated task envelope")?;
        Ok(envelope.task)
    }

    /// `PATCH /rpc/tasks/:id/title`: persist the user-entered session title.
    /// The task stream subsequently fans the same title out to navigation.
    pub async fn update_task_title(
        &self,
        task_id: server_contract::TaskId,
        title: impl Into<String>,
    ) -> Result<Task> {
        let envelope: TaskEnvelope = self
            .session_json_response(
                self.http
                    .patch(format!("{}{}", self.base_url, paths::task_title(task_id)))
                    .json(&server_contract::UpdateTaskTitleRequest {
                        title: title.into(),
                    }),
                "update task title",
            )
            .await?;
        Ok(envelope.task)
    }

    /// `POST /rpc/tasks/:id/cancel`: best-effort cancellation of a task's
    /// active run before archiving it.
    pub async fn cancel_task(&self, task_id: server_contract::TaskId) -> Result<()> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, paths::task_cancel(task_id)))
            .send()
            .await
            .context("cancel task request")?;
        // A run that finished before the archive request is already stopped.
        if !response.status().is_success() && response.status() != reqwest::StatusCode::NOT_FOUND {
            bail!("cancel task failed: {}", response.status());
        }
        Ok(())
    }

    /// `DELETE /rpc/tasks/:id/queue/:item_id`: take a queued message back
    /// before it becomes a turn.
    pub async fn withdraw_queued_message(
        &self,
        task_id: server_contract::TaskId,
        item_id: uuid::Uuid,
    ) -> Result<()> {
        self.empty_response(
            self.http.delete(format!(
                "{}{}",
                self.base_url,
                paths::session_queue_item(task_id, item_id)
            )),
            "withdraw queued message",
        )
        .await
    }

    /// `POST /rpc/tasks/:id/queue`: send a message written while a turn runs.
    /// It waits in the session's queue with its images, context and skills, or
    /// starts at once if the turn ended in the meantime.
    pub async fn queue_task_message(
        &self,
        task_id: server_contract::TaskId,
        body: &SendTaskMessageRequest,
    ) -> Result<QueueTaskMessageResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::session_queue(task_id)
            ))
            .json(body)
            .send()
            .await
            .context("queue task message request")?;
        if !response.status().is_success() {
            bail!("queue task message failed: {}", response.status());
        }
        response.json().await.context("decode queued message")
    }

    /// `PATCH /rpc/tasks/:id/queue/:item_id`: replace a queued message's text;
    /// its place and attachments stay.
    pub async fn edit_queued_message(
        &self,
        task_id: server_contract::TaskId,
        item_id: uuid::Uuid,
        prompt: &str,
    ) -> Result<()> {
        self.empty_response(
            self.http
                .patch(format!(
                    "{}{}",
                    self.base_url,
                    paths::session_queue_item(task_id, item_id)
                ))
                .json(&serde_json::json!({ "prompt": prompt })),
            "edit queued message",
        )
        .await
    }

    /// `PUT /rpc/tasks/:id/queue`: put the session's queue in this order.
    /// Fails if the queue changed since it was read.
    pub async fn reorder_session_queue(
        &self,
        task_id: server_contract::TaskId,
        item_ids: &[uuid::Uuid],
    ) -> Result<()> {
        self.empty_response(
            self.http
                .put(format!(
                    "{}{}",
                    self.base_url,
                    paths::session_queue(task_id)
                ))
                .json(&serde_json::json!({ "item_ids": item_ids })),
            "reorder session queue",
        )
        .await
    }

    /// `POST /rpc/tasks/:id/queue/:item_id/send`: stop the running turn and
    /// start this queued message instead.
    pub async fn send_queued_message_now(
        &self,
        task_id: server_contract::TaskId,
        item_id: uuid::Uuid,
    ) -> Result<SendQueuedMessageNowResponse> {
        let response = self
            .http
            .post(format!(
                "{}{}",
                self.base_url,
                paths::session_queue_item_send(task_id, item_id)
            ))
            .send()
            .await
            .context("send queued message request")?;
        if !response.status().is_success() {
            bail!("send queued message failed: {}", response.status());
        }
        response.json().await.context("decode send queued message")
    }

    /// `POST /rpc/task-runs/:id/cancel`: cancel the exact run selected by the
    /// task-run stream instead of relying on a possibly stale task hint.
    pub async fn cancel_task_run(&self, run_id: server_contract::RunId) -> Result<()> {
        let response = self
            .http
            .post(format!("{}{}", self.base_url, paths::run_cancel(run_id)))
            .send()
            .await
            .context("cancel task run request")?;
        if !response.status().is_success() {
            bail!("cancel task run failed: {}", response.status());
        }
        Ok(())
    }

    /// `GET /rpc/ui-state`: load the shared key/value document used for
    /// prompt drafts and other renderer-independent UI persistence.
    pub async fn get_ui_state_envelope(&self) -> Result<UiStateEnvelope> {
        let response = self
            .http
            .get(format!("{}{}", self.base_url, paths::UI_STATE))
            .send()
            .await
            .context("ui-state request")?;
        if !response.status().is_success() {
            bail!("ui-state request failed: {}", response.status());
        }
        let envelope: UiStateEnvelope =
            response.json().await.context("decode ui-state envelope")?;
        Ok(envelope)
    }

    /// `PUT /rpc/ui-state`: merge a patch into the shared document. JSON null
    /// removes a key, matching the original client contract.
    pub async fn update_ui_state_envelope(&self, patch: &UiStatePatch) -> Result<UiStateEnvelope> {
        let response = self
            .http
            .put(format!("{}{}", self.base_url, paths::UI_STATE))
            .json(patch)
            .send()
            .await
            .context("update ui-state request")?;
        if !response.status().is_success() {
            bail!("update ui-state failed: {}", response.status());
        }
        let envelope: UiStateEnvelope = response
            .json()
            .await
            .context("decode updated ui-state envelope")?;
        Ok(envelope)
    }

    /// Read the persisted document without its database identity.
    pub async fn get_ui_state(&self) -> Result<UiStatePatch> {
        Ok(self.get_ui_state_envelope().await?.ui_state)
    }

    /// Merge a patch and return only the persisted document.
    pub async fn update_ui_state(&self, patch: &UiStatePatch) -> Result<UiStatePatch> {
        Ok(self.update_ui_state_envelope(patch).await?.ui_state)
    }

    /// Subscribe to the task stream for one project, or every project when
    /// `project_id` is `None` (the cross-project inbox). Tasks arrive as an
    /// id-keyed map under `/tasks`; read them with `document.collection_as`.
    pub fn subscribe_tasks(
        &self,
        project_id: Option<server_contract::ProjectId>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        let path = match project_id {
            Some(id) => format!("{}?project_id={id}", paths::TASK_STREAM),
            None => paths::TASK_STREAM.to_string(),
        };
        subscribe_with_auth(
            &self.base_url,
            &path,
            serde_json::json!({ "tasks": {} }),
            self.auth_token.clone(),
        )
    }

    /// Subscribe to the authoritative draft collection for one project.
    /// Drafts arrive as an id-keyed map under `/task_drafts`; each flattened
    /// event also carries its project id, matching the pinned renderer hook.
    pub fn subscribe_task_drafts(
        &self,
        project_id: server_contract::ProjectId,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        subscribe_with_auth(
            &self.base_url,
            &paths::task_drafts_stream(project_id),
            serde_json::json!({ "task_drafts": {} }),
            self.auth_token.clone(),
        )
    }

    /// Subscribe to a task's run stream. Runs arrive as an id-keyed map under
    /// `/task_runs`; read them with `document.collection_as`.
    pub fn subscribe_task_runs(
        &self,
        task_id: server_contract::TaskId,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        subscribe_with_auth(
            &self.base_url,
            &paths::task_runs_stream(task_id),
            serde_json::json!({ "task_runs": {} }),
            self.auth_token.clone(),
        )
    }

    /// Subscribe to the executor sessions that persist each run's original
    /// prompt. Sessions arrive as an id-keyed map under `/task_sessions`.
    pub fn subscribe_task_sessions(
        &self,
        task_id: server_contract::TaskId,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        subscribe_with_auth(
            &self.base_url,
            &paths::task_sessions_stream(task_id),
            serde_json::json!({ "task_sessions": {} }),
            self.auth_token.clone(),
        )
    }

    /// Subscribe to a session's queue. Messages arrive as an id-keyed map under
    /// `/session_queue` and leave when they become a turn or are withdrawn.
    pub fn subscribe_session_queue(
        &self,
        task_id: server_contract::TaskId,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        subscribe_with_auth(
            &self.base_url,
            &paths::session_queue_stream(task_id),
            serde_json::json!({ "session_queue": {} }),
            self.auth_token.clone(),
        )
    }

    /// Subscribe to one task run's log stream. Log entries accumulate as an
    /// array under `/entries`.
    pub fn subscribe_run_logs(
        &self,
        run_id: server_contract::RunId,
    ) -> tokio::sync::mpsc::UnboundedReceiver<StreamEvent> {
        subscribe_with_auth(
            &self.base_url,
            &paths::run_logs_stream(run_id),
            serde_json::json!({ "entries": [], "approvals": {} }),
            self.auth_token.clone(),
        )
    }

    /// Poll `/health` until it succeeds or the deadline passes. Connection
    /// errors are expected while the child is still booting.
    pub async fn wait_until_healthy(&self, deadline: Duration) -> Result<()> {
        let started = std::time::Instant::now();
        loop {
            if matches!(self.health().await, Ok(true)) {
                return Ok(());
            }
            if started.elapsed() > deadline {
                bail!(
                    "backend at {} not healthy after {:?}",
                    self.base_url,
                    deadline
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl BackendClient {
    pub async fn agent_launch_settings(
        &self,
    ) -> Result<server_contract::AgentLaunchSettingsEnvelope> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/executor/launch-settings", self.base_url)),
            "agent_launch_settings",
        )
        .await
    }

    pub async fn question_tool(&self) -> Result<server_contract::QuestionToolEnvelope> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/executor/question-tool", self.base_url)),
            "question_tool",
        )
        .await
    }

    pub async fn mobile_interfaces(&self) -> Result<server_contract::MobileInterfacesResponse> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/mobile/interfaces", self.base_url)),
            "mobile_interfaces",
        )
        .await
    }

    pub async fn mobile_address_preference(
        &self,
    ) -> Result<server_contract::MobileAddressPreference> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/mobile/address-preference", self.base_url)),
            "mobile_address_preference",
        )
        .await
    }

    pub async fn mobile_devices(&self) -> Result<server_contract::MobileDevicesResponse> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/mobile/devices", self.base_url)),
            "mobile_devices",
        )
        .await
    }

    pub async fn automations(&self) -> Result<server_contract::AutomationList> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::AUTOMATIONS)),
            "automations",
        )
        .await
    }

    /// One automation with its runs, newest first.
    pub async fn automation(
        &self,
        id: server_contract::AutomationId,
    ) -> Result<server_contract::AutomationDetail> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::automation(id))),
            "automation",
        )
        .await
    }

    pub async fn create_automation(
        &self,
        request: &server_contract::CreateAutomationRequest,
    ) -> Result<server_contract::Automation> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::AUTOMATIONS))
                .json(request),
            "create automation",
        )
        .await
    }

    pub async fn update_automation(
        &self,
        id: server_contract::AutomationId,
        patch: &server_contract::UpdateAutomationRequest,
    ) -> Result<server_contract::Automation> {
        self.json_response(
            self.http
                .patch(format!("{}{}", self.base_url, paths::automation(id)))
                .json(patch),
            "update automation",
        )
        .await
    }

    /// Removes the automation; the sessions it ran in stay.
    pub async fn delete_automation(&self, id: server_contract::AutomationId) -> Result<()> {
        self.empty_response(
            self.http
                .delete(format!("{}{}", self.base_url, paths::automation(id))),
            "delete automation",
        )
        .await
    }

    /// Starts a run now, without the precheck.
    pub async fn run_automation(
        &self,
        id: server_contract::AutomationId,
    ) -> Result<server_contract::AutomationRun> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::automation_run(id))),
            "run automation",
        )
        .await
    }

    /// Marks every run of the automation read.
    pub async fn mark_automation_read(
        &self,
        id: server_contract::AutomationId,
    ) -> Result<server_contract::Automation> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::automation_read(id))),
            "mark automation read",
        )
        .await
    }

    /// The configured remote hosts, each probed for its status.
    pub async fn remote_hosts(&self) -> Result<Vec<server_contract::RemoteHost>> {
        self.json_response(
            self.http
                .get(format!("{}{}", self.base_url, paths::REMOTE_HOSTS)),
            "remote_hosts",
        )
        .await
    }

    /// Adds a remote host. The server probes it with the key before saving
    /// and keeps the key in the OS keychain.
    pub async fn add_remote_host(
        &self,
        host: &server_contract::AddRemoteHost,
    ) -> Result<server_contract::RemoteHost> {
        self.json_response(
            self.http
                .post(format!("{}{}", self.base_url, paths::REMOTE_HOSTS))
                .json(host),
            "add_remote_host",
        )
        .await
    }

    /// Changes the fields present in `update`.
    pub async fn update_remote_host(
        &self,
        id: server_contract::RemoteHostId,
        update: &server_contract::UpdateRemoteHost,
    ) -> Result<server_contract::RemoteHost> {
        self.json_response(
            self.http
                .patch(format!("{}{}/{id}", self.base_url, paths::REMOTE_HOSTS))
                .json(update),
            "update_remote_host",
        )
        .await
    }

    /// Removes the host and its key.
    pub async fn remove_remote_host(&self, id: server_contract::RemoteHostId) -> Result<()> {
        self.empty_response(
            self.http
                .delete(format!("{}{}/{id}", self.base_url, paths::REMOTE_HOSTS)),
            "remove_remote_host",
        )
        .await
    }

    /// Probes the host now.
    pub async fn check_remote_host(
        &self,
        id: server_contract::RemoteHostId,
    ) -> Result<server_contract::RemoteHostStatus> {
        let check: server_contract::RemoteHostCheck = self
            .json_response(
                self.http.post(format!(
                    "{}{}/{id}/check",
                    self.base_url,
                    paths::REMOTE_HOSTS
                )),
                "check_remote_host",
            )
            .await?;
        Ok(check.status)
    }

    /// Whether a running remote turn still has its host's event stream;
    /// `None` once the run is not a running turn on a host (it ended).
    pub async fn remote_turn_connection(
        &self,
        run_id: RunId,
    ) -> Result<Option<server_contract::RemoteTurnConnection>> {
        let response = self
            .unless_gone(
                self.http.get(format!(
                    "{}{}/turns/{run_id}",
                    self.base_url,
                    paths::REMOTE_HOSTS
                )),
                "remote_turn_connection",
            )
            .await?;
        match response {
            Some(response) => Ok(Some(
                response
                    .json()
                    .await
                    .context("decode remote_turn_connection response")?,
            )),
            None => Ok(None),
        }
    }

    /// The composer's Reconnect: the turn polls its host now. `false` when
    /// the run already ended, so there is nothing to reconnect.
    pub async fn reconnect_remote_turn(&self, run_id: RunId) -> Result<bool> {
        Ok(self
            .unless_gone(
                self.http.post(format!(
                    "{}{}/turns/{run_id}/reconnect",
                    self.base_url,
                    paths::REMOTE_HOSTS
                )),
                "reconnect_remote_turn",
            )
            .await?
            .is_some())
    }

    /// A successful response, `None` for 404, or the error as
    /// [`Self::json_response`] reports it.
    async fn unless_gone(
        &self,
        request: reqwest::RequestBuilder,
        operation: &'static str,
    ) -> Result<Option<reqwest::Response>> {
        let response = request
            .send()
            .await
            .with_context(|| format!("{operation} request"))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            let detail = server_error_detail(&detail);
            if detail.is_empty() {
                bail!("{operation} failed: {status}");
            }
            bail!("{operation} failed: {status}: {detail}");
        }
        Ok(Some(response))
    }

    pub async fn cloud_status(&self) -> Result<server_contract::CloudStatus> {
        self.json_response(
            self.http.get(format!("{}/rpc/cloud/status", self.base_url)),
            "cloud_status",
        )
        .await
    }

    /// Check credentials after an explicit Cloud action, even before opting in.
    pub async fn cloud_status_for_action(&self) -> Result<server_contract::CloudStatus> {
        self.json_response(
            self.http.get(format!(
                "{}/rpc/cloud/status?check_credentials=true",
                self.base_url
            )),
            "cloud_status",
        )
        .await
    }

    pub async fn agent_sign_in_status(&self) -> Result<server_contract::AgentSignInStatusResponse> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/agent-sign-in", self.base_url)),
            "agent_sign_in_status",
        )
        .await
    }

    pub async fn archived_worktrees(&self) -> Result<server_contract::ArchivedWorktreesEnvelope> {
        self.json_response(
            self.http.get(format!(
                "{}/rpc/developer/archived-worktrees",
                self.base_url
            )),
            "archived_worktrees",
        )
        .await
    }

    pub async fn update_agent_launch_settings(
        &self,
        request: &server_contract::UpdateAgentLaunchSettingsRequest,
    ) -> Result<server_contract::AgentLaunchSettingsEnvelope> {
        self.session_json_response(
            self.http
                .put(format!("{}/rpc/executor/launch-settings", self.base_url))
                .json(request),
            "update_agent_launch_settings",
        )
        .await
    }

    pub async fn update_question_tool(
        &self,
        request: &server_contract::UpdateQuestionToolRequest,
    ) -> Result<server_contract::QuestionToolEnvelope> {
        self.json_response(
            self.http
                .put(format!("{}/rpc/executor/question-tool", self.base_url))
                .json(request),
            "update_question_tool",
        )
        .await
    }

    pub async fn update_mobile_address_preference(
        &self,
        request: &server_contract::MobileAddressPreference,
    ) -> Result<server_contract::MobileAddressPreference> {
        self.json_response(
            self.http
                .put(format!("{}/rpc/mobile/address-preference", self.base_url))
                .json(request),
            "update_mobile_address_preference",
        )
        .await
    }

    pub async fn update_archived_worktree_limit(
        &self,
        request: &server_contract::UpdateArchivedWorktreeLimitRequest,
    ) -> Result<server_contract::ArchivedWorktreesEnvelope> {
        self.json_response(
            self.http
                .put(format!(
                    "{}/rpc/developer/archived-worktrees",
                    self.base_url
                ))
                .json(request),
            "update_archived_worktree_limit",
        )
        .await
    }

    pub async fn update_merge_auto_archive(
        &self,
        request: &server_contract::UpdateMergeAutoArchiveRequest,
    ) -> Result<server_contract::ArchivedWorktreesEnvelope> {
        self.json_response(
            self.http
                .put(format!(
                    "{}/rpc/developer/merge-auto-archive",
                    self.base_url
                ))
                .json(request),
            "update_merge_auto_archive",
        )
        .await
    }

    pub async fn mobile_pairing_offer(
        &self,
        request: &server_contract::PairingOfferRequest,
    ) -> Result<server_contract::PairingOfferResponse> {
        self.json_response(
            self.http
                .post(format!("{}/rpc/mobile/pairing-offer", self.base_url))
                .json(request),
            "mobile_pairing_offer",
        )
        .await
    }

    pub async fn revoke_mobile_device(&self, device_id: uuid::Uuid) -> Result<()> {
        self.empty_response(
            self.http
                .delete(format!("{}/rpc/mobile/devices/{device_id}", self.base_url)),
            "revoke_mobile_device",
        )
        .await
    }

    pub async fn cloud_login(&self) -> Result<()> {
        let response = self
            .http
            .post(format!("{}/rpc/cloud/login", self.base_url))
            .send()
            .await
            .context("cloud_login request")?;
        if !response.status().is_success() {
            bail!("cloud_login failed: {}", response.status());
        }
        Ok(())
    }

    pub async fn cloud_logout(&self) -> Result<()> {
        let response = self
            .http
            .post(format!("{}/rpc/cloud/logout", self.base_url))
            .send()
            .await
            .context("cloud_logout request")?;
        if !response.status().is_success() {
            bail!("cloud_logout failed: {}", response.status());
        }
        Ok(())
    }

    pub async fn cloud_cancel(&self) -> Result<()> {
        let response = self
            .http
            .post(format!("{}/rpc/cloud/cancel", self.base_url))
            .send()
            .await
            .context("cloud_cancel request")?;
        if !response.status().is_success() {
            bail!("cloud_cancel failed: {}", response.status());
        }
        Ok(())
    }

    pub async fn session_list(
        &self,
        query: &server_contract::SessionListQuery,
    ) -> Result<server_contract::SessionPage> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/session-list", self.base_url))
                .query(query),
            "session_list",
        )
        .await
    }

    pub async fn task_delete_plan(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::SessionDeletePlan> {
        self.json_response(
            git_paced(
                self.http
                    .get(format!("{}/rpc/tasks/{task_id}/delete-plan", self.base_url)),
            ),
            "task_delete_plan",
        )
        .await
    }

    pub async fn set_task_icon(&self, task_id: TaskId, icon: Option<&str>) -> Result<Task> {
        let envelope: TaskEnvelope = self
            .json_response(
                self.http
                    .post(format!("{}/rpc/tasks/{task_id}/icon", self.base_url))
                    .json(&serde_json::json!({ "icon": icon })),
                "set_task_icon",
            )
            .await?;
        Ok(envelope.task)
    }

    /// Where the session runs: this computer, Cloud, or a remote host.
    pub async fn cloud_session(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::SessionLocationResponse> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/cloud/sessions/{task_id}", self.base_url)),
            "cloud_session",
        )
        .await
    }

    /// The session's cloud result that waits for a choice, if any.
    pub async fn cloud_waiting_result(
        &self,
        task_id: TaskId,
    ) -> Result<Option<crate::CloudWaitingResult>> {
        self.json_response(
            self.http.get(format!(
                "{}/rpc/cloud/sessions/{task_id}/waiting-result",
                self.base_url
            )),
            "cloud_waiting_result",
        )
        .await
    }

    /// Carries out the choice about the session's waiting cloud result. The
    /// run names the result the choice was made about, so a choice made about
    /// a result that is no longer the waiting one is refused.
    pub async fn resolve_cloud_result(
        &self,
        task_id: TaskId,
        task_run_id: RunId,
        choice: crate::CloudResultChoice,
    ) -> Result<crate::CloudResolution> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!(
                        "{}/rpc/cloud/sessions/{task_id}/waiting-result/resolution",
                        self.base_url
                    ))
                    .json(&serde_json::json!({ "task_run_id": task_run_id, "choice": choice })),
            ),
            "resolve_cloud_result",
        )
        .await
    }

    /// Moves a started session to run its next turn on this computer or in
    /// Cloud. Its files and its agent's conversation follow when that turn
    /// starts. A session on a remote host stays there.
    pub async fn move_cloud_session(
        &self,
        task_id: TaskId,
        location: crate::ExecutionLocation,
    ) -> Result<()> {
        let _: serde_json::Value = self
            .json_response(
                self.http
                    .post(format!(
                        "{}/rpc/cloud/sessions/{task_id}/location",
                        self.base_url
                    ))
                    .json(&serde_json::json!({ "location": location })),
                "move_cloud_session",
            )
            .await?;
        Ok(())
    }

    pub async fn cloud_screen(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::CloudScreenResponse> {
        self.json_response(
            git_paced(self.http.post(format!(
                "{}/rpc/cloud/sessions/{task_id}/screen",
                self.base_url
            ))),
            "cloud_screen",
        )
        .await
    }

    pub async fn cloud_agent_sign_in_status(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::AgentSignInStatusResponse> {
        self.json_response(
            self.http.get(format!(
                "{}/rpc/cloud/sessions/{task_id}/agent-sign-in",
                self.base_url
            )),
            "cloud_agent_sign_in_status",
        )
        .await
    }

    pub async fn agent_sign_in_start(
        &self,
        agent: &str,
    ) -> Result<server_contract::AgentSignInFlowResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!("{}/rpc/agent-sign-in/{agent}/start", self.base_url)),
            ),
            "agent_sign_in_start",
        )
        .await
    }

    pub async fn agent_sign_in_code(
        &self,
        agent: &str,
        code: &str,
    ) -> Result<server_contract::AgentSignInFlowResponse> {
        self.json_response(
            self.http
                .post(format!("{}/rpc/agent-sign-in/{agent}/code", self.base_url))
                .json(&serde_json::json!({ "code": code })),
            "agent_sign_in_code",
        )
        .await
    }

    pub async fn agent_sign_in_cancel(&self, agent: &str) -> Result<()> {
        let response = self
            .http
            .post(format!(
                "{}/rpc/agent-sign-in/{agent}/cancel",
                self.base_url
            ))
            .send()
            .await
            .context("agent_sign_in_cancel request")?;
        if !response.status().is_success() {
            bail!("agent_sign_in_cancel failed: {}", response.status());
        }
        Ok(())
    }

    pub async fn cloud_agent_sign_in_start(
        &self,
        task_id: TaskId,
        agent: &str,
    ) -> Result<server_contract::AgentSignInFlowResponse> {
        self.json_response(
            git_paced(self.http.post(format!(
                "{}/rpc/cloud/sessions/{task_id}/agent-sign-in/{agent}/start",
                self.base_url
            ))),
            "cloud_agent_sign_in_start",
        )
        .await
    }

    pub async fn cloud_agent_sign_in_code(
        &self,
        task_id: TaskId,
        agent: &str,
        code: &str,
    ) -> Result<server_contract::AgentSignInFlowResponse> {
        self.json_response(
            self.http
                .post(format!(
                    "{}/rpc/cloud/sessions/{task_id}/agent-sign-in/{agent}/code",
                    self.base_url
                ))
                .json(&serde_json::json!({ "code": code })),
            "cloud_agent_sign_in_code",
        )
        .await
    }

    pub async fn cloud_agent_sign_in_cancel(&self, task_id: TaskId, agent: &str) -> Result<()> {
        let response = self
            .http
            .post(format!(
                "{}/rpc/cloud/sessions/{task_id}/agent-sign-in/{agent}/cancel",
                self.base_url
            ))
            .send()
            .await
            .context("cloud_agent_sign_in_cancel request")?;
        if !response.status().is_success() {
            bail!("cloud_agent_sign_in_cancel failed: {}", response.status());
        }
        Ok(())
    }

    /// Starts a turn on the session's repository on a cloud machine, from the
    /// snapshot the session's computer pushed there.
    pub async fn start_cloud_turn(
        &self,
        task_id: TaskId,
        request: &server_contract::CloudStartRequest,
    ) -> Result<server_contract::CloudStartResponse> {
        self.json_response(
            git_paced(
                self.http
                    .post(format!(
                        "{}/rpc/cloud/repositories/{task_id}/start",
                        self.base_url
                    ))
                    .json(request),
            ),
            "start_cloud_turn",
        )
        .await
    }

    pub async fn cloud_run_snapshot(
        &self,
        run_id: RunId,
        cursor: u64,
    ) -> Result<server_contract::CloudSnapshotResponse> {
        self.json_response(
            self.http
                .get(format!(
                    "{}/rpc/cloud/runs/{run_id}/snapshot",
                    self.base_url
                ))
                .query(&[("cursor", cursor)]),
            "cloud_run_snapshot",
        )
        .await
    }

    pub async fn cloud_run_diff(
        &self,
        run_id: RunId,
    ) -> Result<server_contract::CloudDiffResponse> {
        self.json_response(
            self.http
                .get(format!("{}/rpc/cloud/runs/{run_id}/diff", self.base_url)),
            "cloud_run_diff",
        )
        .await
    }
}

impl BackendClient {
    pub fn subscribe_session_list(
        &self,
        query: &server_contract::SessionListWindowQuery,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<StreamEvent>> {
        let request = self
            .http
            .get(format!("{}/streams/session-list", self.base_url))
            .query(query)
            .build()
            .context("encode session list window")?;
        let url = request.url();
        let path = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        };
        Ok(subscribe_with_auth(
            &self.base_url,
            &path,
            serde_json::json!({"tasks": {}, "counts": {}}),
            self.auth_token.clone(),
        ))
    }
}
