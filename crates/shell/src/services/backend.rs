//! Portable backend access for the service drivers.
//!
//! [`Backend`] is the endpoint catalogue the drivers call: each method builds
//! a relative [`Request`] from backend-protocol types, sends it through the
//! host's [`Transport`], and decodes the response with the same status, error
//! envelope and timeout policy the native client applies to that route.
//! Base URL, authentication and sockets belong to the transport adapter.
//! Feeds (`subscribe_*`) live in `feeds.rs` and share the same transport.

use std::rc::Rc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use backend_protocol::types::{
    EnsureProjectRequest, ImageEnvelope, ImageMetadataResponse, ImageUploadMultipart,
    MetadataQuery, Project, ProjectEntriesEnvelope, ProjectEntriesQuery, ProjectEnvelope,
    ProjectId, ProjectSearchQuery, ProjectSearchResponse, ProjectsEnvelope, SendTaskMessageRequest,
    SetProjectBadgeColorRequest, SkillsEnvelope, StartedExecution, Task, TaskEnvelope, TaskId,
    TaskLastMessageResponse,
};
use backend_protocol::{
    paths, AppearanceConfigEnvelope, BranchListResponse, BranchStatusResponse, CbaseDocument,
    CbasePersistResponse, CbaseQueryRequest, CleanupWorktreesRequest, CleanupWorktreesResponse,
    CliStatusResponse, CloudResolution, CloudResultChoice, CloudWaitingResult, CommitRequest,
    CommitResponse, CopyEntryRequest, CopyEntryResponse, CreateDirectoryRequest,
    CreateDirectoryResponse, CurrentBranchResponse, DecoratedTreeResponse,
    DeleteProjectFileResponse, DiffQuery, DiscardFilesRequest, EditorConfigEnvelope,
    ExecutionLocation, ExecutorInstallStatusResult, ExecutorProfileEnvelope, FlagRegistryResponse,
    GitScope, GitStatusResponse, McpConfigQuery, McpConfigResponse, McpConfigSaveResponse,
    McpStatusResult, MediaEnvelope, MediaQuery, MergeSettingsEnvelope, MergeTaskRunRequest,
    MergeTaskRunResponse, NotificationConfigEnvelope, PathProbeBatchResponse, PathProbeRequest,
    PathProbeScope, PiCredentialInfo, PiCredentialMutationResult, PiModelOption,
    PreferencesEnvelope, ProjectFileEnvelope, ProjectFileQuery, QueueTaskMessageResponse,
    RebaseTaskRunRequest, RebaseTaskRunResponse, RenameEntryRequest, RenameEntryResponse,
    RevealInFinderRequest, RunId, SaveMcpConfigRequest, SendQueuedMessageNowResponse,
    SetPropertyRequest, StageRequest, TaskContextRefsEnvelope, TaskExchangeTurnsResponse,
    TaskRunAbsolutePathResponse, TaskRunEntriesQuery, TaskRunFileEnvelope, TaskRunFileQuery,
    TaskRunRevealRequest, UiStateEnvelope, UiStatePatch, UnstageRequest,
    UpdateAppearanceConfigRequest, UpdateEditorConfigRequest, UpdateExecutorProfileRequest,
    UpdateMergeSettingsRequest, UpdateNotificationConfigRequest, UpdatePreferencesRequest,
    WorkingDiffResponse, WorkspaceScope, WorktreeInfoResponse, WorktreeSizesResponse,
    WriteBinaryFileMultipart, WriteBinaryFileResponse, WriteProjectFileRequest,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use ui_core::host::{HostError, Method, Request, Response, Transport};

use super::rt;

/// Reads are refreshed constantly; a stalled sidecar must not freeze the
/// panel behind them.
pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Work whose length belongs to the repository (cutting a worktree, a squash,
/// a push, spawning an executor) runs to completion on the server, so the
/// client waits for it rather than reporting a failure for work that lands.
pub(super) const GIT_OPERATION_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Model catalogs may refresh every provider before answering.
const MODEL_CATALOG_TIMEOUT: Duration = Duration::from_secs(25);

/// Endpoint catalogue over the host transport. Cheap to clone; every clone
/// shares one transport.
#[derive(Clone)]
pub(crate) struct Backend {
    transport: Rc<dyn Transport>,
}

impl Backend {
    pub(crate) fn new(transport: Rc<dyn Transport>) -> Self {
        Self { transport }
    }

    pub(super) fn transport(&self) -> &Rc<dyn Transport> {
        &self.transport
    }
}

// ---------------------------------------------------------------------------
// Request construction
// ---------------------------------------------------------------------------

/// One request plus its client-side deadline. Construction errors are kept
/// until send, where they surface under the call's request context.
pub(super) struct Call {
    method: Method,
    path: String,
    query: String,
    body: Option<(String, Vec<u8>)>,
    timeout: Duration,
    error: Option<anyhow::Error>,
}

fn call(method: Method, path: impl Into<String>) -> Call {
    Call {
        method,
        path: path.into(),
        query: String::new(),
        body: None,
        timeout: READ_TIMEOUT,
        error: None,
    }
}

/// The origin the URL builders of backend-protocol get when shared UI wants
/// only a resource's server-relative path; the host resolves that path.
const RELATIVE_ORIGIN: &str = ui_core::host::BACKEND_RESOURCE_ORIGIN;

/// The server-relative path and query of the resource URL `build` makes for
/// an origin, encoded exactly as the builder encodes it.
pub(crate) fn resource_path(build: impl FnOnce(&str) -> Result<String>) -> Option<String> {
    let url = build(RELATIVE_ORIGIN).ok()?;
    url.strip_prefix(RELATIVE_ORIGIN)
        .filter(|path| path.starts_with('/'))
        .map(str::to_owned)
}

/// Routes the server's path table does not name.
const ARCHIVED_WORKTREES: &str = "/rpc/developer/archived-worktrees";
const MERGE_AUTO_ARCHIVE: &str = "/rpc/developer/merge-auto-archive";
const SESSION_LIST: &str = "/rpc/session-list";

fn get(path: impl Into<String>) -> Call {
    call(Method::Get, path)
}

fn post(path: impl Into<String>) -> Call {
    call(Method::Post, path)
}

fn put(path: impl Into<String>) -> Call {
    call(Method::Put, path)
}

fn patch(path: impl Into<String>) -> Call {
    call(Method::Patch, path)
}

fn delete(path: impl Into<String>) -> Call {
    call(Method::Delete, path)
}

impl Call {
    /// Append form-encoded query pairs (absent options are skipped).
    fn query<T: Serialize + ?Sized>(mut self, query: &T) -> Self {
        match serde_urlencoded::to_string(query) {
            Ok(encoded) if encoded.is_empty() => {}
            Ok(encoded) => {
                if !self.query.is_empty() {
                    self.query.push('&');
                }
                self.query.push_str(&encoded);
            }
            Err(error) => self.error = Some(error.into()),
        }
        self
    }

    fn json<T: Serialize + ?Sized>(mut self, body: &T) -> Self {
        match serde_json::to_vec(body) {
            Ok(bytes) => self.body = Some(("application/json".into(), bytes)),
            Err(error) => self.error = Some(error.into()),
        }
        self
    }

    fn multipart(mut self, form: Multipart) -> Self {
        let content_type = format!("multipart/form-data; boundary={}", form.boundary);
        self.body = Some((content_type, form.finish()));
        self
    }

    fn git_paced(self) -> Self {
        self.timeout(GIT_OPERATION_TIMEOUT)
    }

    fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The transport request. A path that already carries a query keeps it
    /// and gains the appended pairs.
    pub(super) fn request(&self) -> Request {
        let mut path_and_query = self.path.clone();
        if !self.query.is_empty() {
            path_and_query.push(if self.path.contains('?') { '&' } else { '?' });
            path_and_query.push_str(&self.query);
        }
        let (content_type, body) = match &self.body {
            Some((content_type, body)) => (Some(content_type.clone()), body.clone()),
            None => (None, Vec::new()),
        };
        Request {
            method: self.method,
            path_and_query,
            content_type,
            body,
        }
    }
}

/// A `multipart/form-data` body with the exact part layout the backend's
/// upload handlers parse.
struct Multipart {
    boundary: String,
    body: Vec<u8>,
}

impl Multipart {
    fn new() -> Self {
        let bits = uuid::Uuid::new_v4().as_u128();
        Self {
            boundary: format!("{:016x}-{:016x}", (bits >> 64) as u64, bits as u64),
            body: Vec::new(),
        }
    }

    fn text(self, name: &str, value: &str) -> Self {
        self.part(name, None, None, value.as_bytes())
    }

    fn file(self, name: &str, file_name: &str, mime: Option<&str>, bytes: &[u8]) -> Self {
        self.part(name, Some(file_name), mime, bytes)
    }

    fn part(
        mut self,
        name: &str,
        file_name: Option<&str>,
        mime: Option<&str>,
        bytes: &[u8],
    ) -> Self {
        self.body
            .extend_from_slice(format!("--{}\r\n", self.boundary).as_bytes());
        self.body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"").as_bytes(),
        );
        if let Some(file_name) = file_name {
            let escaped = file_name
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\r', "\\\r")
                .replace('\n', "\\\n");
            self.body
                .extend_from_slice(format!("; filename=\"{escaped}\"").as_bytes());
        }
        if let Some(mime) = mime {
            self.body
                .extend_from_slice(format!("\r\nContent-Type: {mime}").as_bytes());
        }
        self.body.extend_from_slice(b"\r\n\r\n");
        self.body.extend_from_slice(bytes);
        self.body.extend_from_slice(b"\r\n");
        self
    }

    fn finish(mut self) -> Vec<u8> {
        self.body
            .extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        self.body
    }
}

/// `type/subtype[; parameters]` with token characters, as a part header
/// accepts it.
fn valid_mime(value: &str) -> bool {
    let essence = value.split(';').next().unwrap_or_default().trim();
    let token = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&byte))
    };
    matches!(essence.split_once('/'), Some((kind, sub)) if token(kind) && token(sub))
        && !value.chars().any(char::is_control)
}

// ---------------------------------------------------------------------------
// Response handling
// ---------------------------------------------------------------------------

/// `NNN Reason`, the form status codes take in error messages.
pub(super) struct Status(pub(super) u16);

impl std::fmt::Display for Status {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = http::StatusCode::from_u16(self.0)
            .ok()
            .and_then(|status| status.canonical_reason())
            .unwrap_or("<unknown status code>");
        write!(formatter, "{} {reason}", self.0)
    }
}

fn is_success(response: &Response) -> bool {
    (200..300).contains(&response.status)
}

fn body_text(response: &Response) -> String {
    String::from_utf8_lossy(&response.body).into_owned()
}

/// Prefer the server's structured message; fall back to the trimmed body.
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

/// `op failed: STATUS[: detail]`, the failure of a non-success response.
fn status_failure(response: &Response, operation: &str) -> anyhow::Error {
    let status = Status(response.status);
    let detail = server_error_detail(&body_text(response));
    if detail.is_empty() {
        anyhow!("{operation} failed: {status}")
    } else {
        anyhow!("{operation} failed: {status}: {detail}")
    }
}

fn decode<T: DeserializeOwned>(response: &Response) -> Result<T> {
    serde_json::from_slice(&response.body).map_err(|error| anyhow!(DecodeError(error)))
}

/// Message for a response body that did not decode, as the native client
/// reports it when a call adds no context of its own.
#[derive(Debug)]
struct DecodeError(serde_json::Error);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("error decoding response body")
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// A rejected session request. Only the server-authored detail is shown to
/// the user, so callers can localize transport failures themselves.
#[derive(Debug)]
struct SessionResponseError {
    operation: &'static str,
    status: u16,
    detail: Option<String>,
}

impl std::fmt::Display for SessionResponseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => formatter.write_str(detail),
            None => write!(
                formatter,
                "{} failed: {}",
                self.operation,
                Status(self.status)
            ),
        }
    }
}

impl std::error::Error for SessionResponseError {}

/// The server-authored detail of a rejected session request, if any.
pub(super) fn session_response_detail(error: &anyhow::Error) -> Option<&str> {
    error
        .downcast_ref::<SessionResponseError>()
        .and_then(|error| error.detail.as_deref())
}

/// The status code of a rejected request, as reported by a status-checked
/// call without its own context.
#[derive(Debug)]
struct StatusError {
    status: u16,
    path: String,
}

impl std::fmt::Display for StatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let class = if self.status < 500 {
            "client"
        } else {
            "server"
        };
        write!(
            formatter,
            "HTTP status {class} error ({}) for url ({})",
            Status(self.status),
            self.path
        )
    }
}

impl std::error::Error for StatusError {}

fn transport_error(error: HostError) -> anyhow::Error {
    match error {
        HostError::Io(message) => anyhow!(message),
        other => anyhow!(other),
    }
}

impl Backend {
    /// Send a call under its deadline. Dropping the returned future cancels
    /// the request.
    async fn send(&self, call: Call) -> Result<Response> {
        if let Some(error) = call.error {
            return Err(error);
        }
        let request = call.request();
        match rt::time::timeout(call.timeout, self.transport.request(request)).await {
            Ok(result) => result.map_err(transport_error),
            Err(_) => bail!("operation timed out"),
        }
    }

    /// `op request` / `op failed: STATUS[: detail]` / `decode op response`.
    async fn json_response<T: DeserializeOwned>(&self, call: Call, operation: &str) -> Result<T> {
        let response = self.checked(call, operation).await?;
        decode(&response).with_context(|| format!("decode {operation} response"))
    }

    /// Like [`Backend::json_response`] for routes that answer with no payload.
    async fn empty_response(&self, call: Call, operation: &str) -> Result<()> {
        self.checked(call, operation).await.map(drop)
    }

    async fn checked(&self, call: Call, operation: &str) -> Result<Response> {
        let response = self
            .send(call)
            .await
            .with_context(|| format!("{operation} request"))?;
        if !is_success(&response) {
            return Err(status_failure(&response, operation));
        }
        Ok(response)
    }

    /// Like [`Backend::checked`], with 404 as `None`.
    async fn unless_gone(&self, call: Call, operation: &str) -> Result<Option<Response>> {
        let response = self
            .send(call)
            .await
            .with_context(|| format!("{operation} request"))?;
        if response.status == 404 {
            return Ok(None);
        }
        if !is_success(&response) {
            return Err(status_failure(&response, operation));
        }
        Ok(Some(response))
    }

    /// Session routes surface only the server's detail (minus a
    /// `Bad request:` prefix) through [`session_response_detail`].
    async fn session_json_response<T: DeserializeOwned>(
        &self,
        call: Call,
        operation: &'static str,
    ) -> Result<T> {
        let response = self
            .send(call)
            .await
            .with_context(|| format!("{operation} request"))?;
        if !is_success(&response) {
            let body = body_text(&response);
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
                status: response.status,
                detail: (!detail.is_empty()).then(|| detail.to_owned()),
            }
            .into());
        }
        decode(&response).with_context(|| format!("decode {operation} response"))
    }

    /// Routes reporting `failure: STATUS` without the body.
    async fn status_checked(
        &self,
        call: Call,
        request_context: &str,
        failure: &str,
    ) -> Result<Response> {
        let response = self
            .send(call)
            .await
            .with_context(|| request_context.to_owned())?;
        if !is_success(&response) {
            bail!("{failure}: {}", Status(response.status));
        }
        Ok(response)
    }

    async fn status_json<T: DeserializeOwned>(
        &self,
        call: Call,
        request_context: &str,
        failure: &str,
        decode_context: &str,
    ) -> Result<T> {
        let response = self.status_checked(call, request_context, failure).await?;
        decode(&response).with_context(|| decode_context.to_owned())
    }

    /// Routes reporting `failure: STATUS: <raw body>`.
    async fn detail_checked(
        &self,
        call: Call,
        request_context: &str,
        failure: &str,
    ) -> Result<Response> {
        let response = self
            .send(call)
            .await
            .with_context(|| request_context.to_owned())?;
        if !is_success(&response) {
            bail!(
                "{failure}: {}: {}",
                Status(response.status),
                body_text(&response)
            );
        }
        Ok(response)
    }

    /// Routes that report a failed status as a status error naming the path.
    async fn for_status(&self, call: Call) -> Result<Response> {
        let path = call.request().path_and_query;
        let response = self.send(call).await?;
        if response.status >= 400 {
            return Err(StatusError {
                status: response.status,
                path,
            }
            .into());
        }
        Ok(response)
    }
}

fn project_envelope_from_run(envelope: TaskRunFileEnvelope) -> ProjectFileEnvelope {
    ProjectFileEnvelope {
        file: backend_protocol::ProjectFile {
            relative_path: envelope.file.relative_path,
            content: envelope.file.content,
            size: envelope.file.size,
            truncated: envelope.file.truncated,
            modified_at: envelope.file.modified_at,
            revision: envelope.file.revision,
        },
    }
}

/// Path and query of an exact binary resource in a checkout or worktree.
fn scoped_binary_file_path(scope: GitScope, relative_path: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("relative_path", relative_path)
        .finish();
    format!("{}?{query}", scope.binary_file_path())
}

// ---------------------------------------------------------------------------
// Endpoint catalogue
// ---------------------------------------------------------------------------

impl Backend {
    pub(crate) async fn executor_profile(&self) -> Result<ExecutorProfileEnvelope> {
        self.status_json(
            get(paths::EXECUTOR_PROFILE),
            "executor profile request",
            "executor profile request failed",
            "decode executor profile envelope",
        )
        .await
    }

    pub(super) async fn executor_install_status(&self) -> Result<ExecutorInstallStatusResult> {
        self.json_response(
            get(paths::EXECUTOR_INSTALL_STATUS),
            "executor install status",
        )
        .await
    }

    pub(super) async fn update_executor_profile(
        &self,
        request: &UpdateExecutorProfileRequest,
    ) -> Result<ExecutorProfileEnvelope> {
        self.json_response(
            put(paths::EXECUTOR_PROFILE).json(request),
            "update executor profile",
        )
        .await
    }

    pub(super) async fn agent_models(
        &self,
        refresh: bool,
    ) -> Result<Vec<backend_protocol::model_catalog::AgentModelOption>> {
        let response = self
            .send(
                get(paths::EXECUTOR_MODELS)
                    .timeout(MODEL_CATALOG_TIMEOUT)
                    .query(&[("refresh", refresh)]),
            )
            .await
            .context("agent model catalog request")?;
        if response.status >= 400 {
            return Err(StatusError {
                status: response.status,
                path: format!("{}?refresh={refresh}", paths::EXECUTOR_MODELS),
            }
            .into());
        }
        decode(&response).context("decode agent model catalog")
    }

    pub(super) async fn antigravity_models(
        &self,
    ) -> Result<Vec<backend_protocol::model_catalog::AgentModelOption>> {
        #[derive(serde::Deserialize)]
        struct Model {
            value: String,
            label: String,
        }
        let response = self
            .for_status(get("/rpc/executor/antigravity/models"))
            .await?;
        let models: Vec<Model> = decode(&response)?;
        Ok(models
            .into_iter()
            .map(|model| {
                backend_protocol::model_catalog::AgentModelOption::plain(
                    backend_protocol::BaseCodingAgent::Antigravity,
                    model.value,
                    model.label,
                )
            })
            .collect())
    }

    pub(super) async fn pi_models(&self) -> Result<Vec<PiModelOption>> {
        self.status_json(
            get(paths::EXECUTOR_PI_MODELS),
            "pi models request",
            "pi models request failed",
            "decode pi model list",
        )
        .await
    }

    pub(super) async fn pi_credentials(&self) -> Result<Vec<PiCredentialInfo>> {
        self.json_response(get(paths::EXECUTOR_PI_CREDENTIALS), "pi credentials")
            .await
    }

    pub(super) async fn set_pi_api_key(
        &self,
        provider: &str,
        key: &str,
    ) -> Result<PiCredentialMutationResult> {
        self.json_response(
            put(paths::EXECUTOR_PI_API_KEY).json(&backend_protocol::SetPiApiKeyRequest {
                provider: provider.to_owned(),
                key: key.to_owned(),
            }),
            "set pi API key",
        )
        .await
    }

    pub(super) async fn delete_pi_credential(
        &self,
        provider: &str,
    ) -> Result<PiCredentialMutationResult> {
        self.json_response(
            delete(paths::EXECUTOR_PI_API_KEY).query(&backend_protocol::PiProviderQuery {
                provider: provider.to_owned(),
            }),
            "delete pi credential",
        )
        .await
    }

    pub(super) async fn mcp_config(
        &self,
        executor: Option<backend_protocol::BaseCodingAgent>,
    ) -> Result<McpConfigResponse> {
        self.json_response(
            get(paths::MCP_CONFIG).query(&McpConfigQuery { executor }),
            "MCP config",
        )
        .await
    }

    pub(super) async fn save_mcp_config(
        &self,
        request: &SaveMcpConfigRequest,
    ) -> Result<McpConfigSaveResponse> {
        self.json_response(
            put(paths::MCP_CONFIG)
                .query(&McpConfigQuery {
                    executor: request.executor,
                })
                .json(request),
            "save MCP config",
        )
        .await
    }

    pub(super) async fn mcp_status(
        &self,
        executor: Option<backend_protocol::BaseCodingAgent>,
    ) -> Result<McpStatusResult> {
        self.json_response(
            get(paths::EXECUTOR_MCP_STATUS)
                .query(&backend_protocol::CheckMcpStatusQuery { executor }),
            "MCP status",
        )
        .await
    }

    pub(super) async fn cli_status(&self) -> Result<CliStatusResponse> {
        self.json_response(get(paths::CLI_STATUS), "CLI status")
            .await
    }

    pub(super) async fn editor_config(&self) -> Result<EditorConfigEnvelope> {
        self.json_response(get(paths::PREFERENCES_EDITOR), "editor preferences")
            .await
    }

    pub(super) async fn appearance_config(&self) -> Result<AppearanceConfigEnvelope> {
        self.json_response(get(paths::PREFERENCES_APPEARANCE), "appearance preferences")
            .await
    }

    pub(super) async fn update_appearance_config(
        &self,
        request: &UpdateAppearanceConfigRequest,
    ) -> Result<AppearanceConfigEnvelope> {
        self.json_response(
            put(paths::PREFERENCES_APPEARANCE).json(request),
            "update appearance preferences",
        )
        .await
    }

    pub(super) async fn preferences(&self) -> Result<PreferencesEnvelope> {
        self.json_response(get(paths::PREFERENCES), "preferences")
            .await
    }

    pub(super) async fn update_preferences(
        &self,
        request: &UpdatePreferencesRequest,
    ) -> Result<PreferencesEnvelope> {
        self.json_response(put(paths::PREFERENCES).json(request), "update preferences")
            .await
    }

    pub(super) async fn update_editor_config(
        &self,
        request: &UpdateEditorConfigRequest,
    ) -> Result<EditorConfigEnvelope> {
        self.json_response(
            put(paths::PREFERENCES_EDITOR).json(request),
            "update editor preferences",
        )
        .await
    }

    pub(super) async fn notification_config(&self) -> Result<NotificationConfigEnvelope> {
        self.json_response(
            get(paths::PREFERENCES_NOTIFICATIONS),
            "notification preferences",
        )
        .await
    }

    pub(super) async fn update_notification_config(
        &self,
        request: &UpdateNotificationConfigRequest,
    ) -> Result<NotificationConfigEnvelope> {
        self.json_response(
            put(paths::PREFERENCES_NOTIFICATIONS).json(request),
            "update notification preferences",
        )
        .await
    }

    pub(super) async fn merge_settings(&self) -> Result<MergeSettingsEnvelope> {
        self.json_response(get(paths::PREFERENCES_MERGE), "merge settings")
            .await
    }

    pub(super) async fn update_merge_settings(
        &self,
        request: &UpdateMergeSettingsRequest,
    ) -> Result<MergeSettingsEnvelope> {
        self.json_response(
            put(paths::PREFERENCES_MERGE).json(request),
            "update merge settings",
        )
        .await
    }

    pub(super) async fn worktree_info(&self) -> Result<WorktreeInfoResponse> {
        self.json_response(
            get(paths::DEVELOPER_WORKTREE_INFO),
            "developer worktree info",
        )
        .await
    }

    pub(super) async fn worktree_sizes(&self) -> Result<WorktreeSizesResponse> {
        self.json_response(
            get(paths::DEVELOPER_WORKTREE_SIZES).git_paced(),
            "developer worktree sizes",
        )
        .await
    }

    pub(super) async fn cleanup_worktrees(
        &self,
        paths_to_clean: Option<Vec<String>>,
    ) -> Result<CleanupWorktreesResponse> {
        self.json_response(
            post(paths::DEVELOPER_WORKTREE_CLEANUP)
                .json(&CleanupWorktreesRequest {
                    paths: paths_to_clean,
                })
                .git_paced(),
            "developer worktree cleanup",
        )
        .await
    }

    pub(super) async fn flag_registry(&self) -> Result<FlagRegistryResponse> {
        self.json_response(get(paths::FLAGS_REGISTRY), "feature flag registry")
            .await
    }

    pub(super) async fn list_projects(&self) -> Result<Vec<Project>> {
        let envelope: ProjectsEnvelope = self
            .status_json(
                get(paths::PROJECTS),
                "projects request",
                "projects request failed",
                "decode projects envelope",
            )
            .await?;
        Ok(envelope.projects)
    }

    pub(super) async fn set_project_badge_color(
        &self,
        project_id: ProjectId,
        badge_color: Option<String>,
    ) -> Result<Project> {
        let envelope: ProjectEnvelope = self
            .status_json(
                post(paths::project_badge_color(project_id))
                    .json(&SetProjectBadgeColorRequest { badge_color }),
                "set project badge color request",
                "set project badge color failed",
                "decode project badge color envelope",
            )
            .await?;
        Ok(envelope.into())
    }

    pub(crate) async fn ensure_general_project(&self) -> Result<Project> {
        let envelope: ProjectEnvelope = self
            .status_json(
                post(paths::GENERAL_PROJECT),
                "ensure general project request",
                "ensure general project failed",
                "decode project envelope",
            )
            .await?;
        Ok(envelope.into())
    }

    pub(super) async fn ensure_project(&self, git_repo_path: impl Into<String>) -> Result<Project> {
        let envelope: ProjectEnvelope = self
            .status_json(
                post(paths::ENSURE_PROJECT).json(&EnsureProjectRequest {
                    name: None,
                    git_repo_path: git_repo_path.into(),
                }),
                "ensure project request",
                "ensure project failed",
                "decode project envelope",
            )
            .await?;
        Ok(envelope.into())
    }

    pub(super) async fn project_tree(
        &self,
        project_id: ProjectId,
    ) -> Result<backend_protocol::TreeResponse> {
        let response = self
            .for_status(get(paths::project_tree(project_id)))
            .await?;
        decode(&response).context("decode project tree")
    }

    pub(super) async fn list_attached_workspace_entries(
        &self,
        root: &str,
        recursive: bool,
    ) -> Result<ProjectEntriesEnvelope> {
        self.status_json(
            get(paths::workspace_entries()).query(&backend_protocol::WorkspaceEntriesQuery {
                abs_path: root.into(),
                relative_path: None,
                recursive,
                detail: Some("full".into()),
            }),
            "workspace directory request",
            "workspace directory failed",
            "decode workspace directory",
        )
        .await
    }

    pub(super) async fn read_attached_workspace_file(
        &self,
        root: &str,
        relative_path: &str,
    ) -> Result<ProjectFileEnvelope> {
        self.status_json(
            get(paths::workspace_file()).query(&backend_protocol::WorkspaceFileQuery {
                abs_path: root.into(),
                relative_path: relative_path.into(),
            }),
            "workspace text request",
            "workspace text failed",
            "decode workspace text",
        )
        .await
    }

    pub(super) async fn write_attached_workspace_file(
        &self,
        root: &str,
        request: &WriteProjectFileRequest,
    ) -> Result<ProjectFileEnvelope> {
        let response = self
            .detail_checked(
                put(paths::workspace_file()).json(&serde_json::json!({
                    "abs_path": root,
                    "relative_path": request.relative_path,
                    "content": request.content,
                    "expected_revision": request.expected_revision,
                })),
                "save workspace text request",
                "save workspace text failed",
            )
            .await?;
        decode(&response).context("decode saved workspace text")
    }

    pub(super) async fn list_workspace_entries(
        &self,
        scope: WorkspaceScope,
        query: &ProjectEntriesQuery,
    ) -> Result<ProjectEntriesEnvelope> {
        let call = get(scope.entries_path());
        let call = match scope {
            WorkspaceScope::Project(_) => call.query(query),
            WorkspaceScope::Run(_) => call.query(&TaskRunEntriesQuery {
                relative_path: query.relative_path.clone(),
                recursive: query.recursive,
                detail: query.detail.clone(),
            }),
        };
        self.status_json(
            call,
            "workspace entries request",
            "workspace entries failed",
            "decode workspace entries envelope",
        )
        .await
    }

    pub(crate) async fn probe_workspace_paths(
        &self,
        scope: PathProbeScope,
        paths_to_probe: Vec<String>,
    ) -> Result<PathProbeBatchResponse> {
        self.status_json(
            post(scope.probe_path()).json(&PathProbeRequest {
                paths: paths_to_probe,
            }),
            "workspace path probe request",
            "workspace path probe failed",
            "decode workspace path probe response",
        )
        .await
    }

    pub(super) async fn read_workspace_file(
        &self,
        scope: WorkspaceScope,
        relative_path: impl Into<String>,
    ) -> Result<ProjectFileEnvelope> {
        let relative_path = relative_path.into();
        let call = get(scope.file_path());
        let call = match scope {
            WorkspaceScope::Project(_) => call.query(&ProjectFileQuery { relative_path }),
            WorkspaceScope::Run(_) => call.query(&TaskRunFileQuery { relative_path }),
        };
        let response = self
            .detail_checked(call, "workspace file request", "workspace file failed")
            .await?;
        match scope {
            WorkspaceScope::Project(_) => decode(&response).context("decode project file envelope"),
            WorkspaceScope::Run(_) => decode::<TaskRunFileEnvelope>(&response)
                .context("decode task-run file envelope")
                .map(project_envelope_from_run),
        }
    }

    pub(super) async fn resolve_workspace_file(
        &self,
        scope: WorkspaceScope,
        name: &str,
    ) -> Result<backend_protocol::ResolveFileResponse> {
        let path = match scope {
            WorkspaceScope::Project(id) => format!("/rpc/projects/{id}/resolve-file"),
            WorkspaceScope::Run(id) => format!("/rpc/task-runs/{id}/resolve-file"),
        };
        self.status_json(
            get(path).query(&[("name", name)]),
            "resolve workspace file",
            "resolve workspace file failed",
            "decode resolved workspace file",
        )
        .await
    }

    pub(super) async fn write_workspace_file(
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
                    .detail_checked(
                        put(paths::run_file(run_id)).json(request),
                        "write task-run file request",
                        "write task-run file failed",
                    )
                    .await?;
                decode::<TaskRunFileEnvelope>(&response)
                    .context("decode written task-run file")
                    .map(project_envelope_from_run)
            }
        }
    }

    pub(super) async fn write_project_file(
        &self,
        project_id: ProjectId,
        request: &WriteProjectFileRequest,
    ) -> Result<ProjectFileEnvelope> {
        let response = self
            .detail_checked(
                put(paths::project_file(project_id)).json(request),
                "write project file request",
                "write project file failed",
            )
            .await?;
        decode(&response).context("decode written project file")
    }

    pub(super) async fn upload_project_binary_file(
        &self,
        project_id: ProjectId,
        upload: &WriteBinaryFileMultipart,
    ) -> Result<WriteBinaryFileResponse> {
        let file_name = upload
            .relative_path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("file");
        let form = Multipart::new()
            .text("relative_path", &upload.relative_path)
            .file("file", file_name, None, &upload.file);
        let response = self
            .detail_checked(
                post(paths::project_binary_file(project_id)).multipart(form),
                "upload project binary file request",
                "upload project binary file failed",
            )
            .await?;
        decode(&response).context("decode uploaded project binary file")
    }

    pub(super) async fn delete_project_file(
        &self,
        project_id: ProjectId,
        relative_path: impl Into<String>,
    ) -> Result<DeleteProjectFileResponse> {
        self.status_json(
            delete(paths::project_file(project_id)).query(&ProjectFileQuery {
                relative_path: relative_path.into(),
            }),
            "delete project file request",
            "delete project file failed",
            "decode deleted project file",
        )
        .await
    }

    pub(super) async fn create_project_directory(
        &self,
        project_id: ProjectId,
        request: &CreateDirectoryRequest,
    ) -> Result<CreateDirectoryResponse> {
        self.status_json(
            post(paths::project_directory(project_id)).json(request),
            "create project directory request",
            "create project directory failed",
            "decode created project directory",
        )
        .await
    }

    pub(super) async fn query_cbase(
        &self,
        project_id: ProjectId,
        request: &CbaseQueryRequest,
    ) -> Result<CbaseDocument> {
        self.json_response(
            post(paths::project_cbase_query(project_id)).json(request),
            "query cbase",
        )
        .await
    }

    pub(super) async fn persist_cbase(
        &self,
        project_id: ProjectId,
        request: &backend_protocol::PersistInput,
    ) -> Result<CbasePersistResponse> {
        self.json_response(
            post(paths::project_cbase_persist(project_id)).json(request),
            "persist cbase",
        )
        .await
    }

    pub(super) async fn set_cbase_property(
        &self,
        project_id: ProjectId,
        request: &SetPropertyRequest,
    ) -> Result<()> {
        self.empty_response(
            post(paths::project_cbase_set_property(project_id)).json(request),
            "set cbase property",
        )
        .await
    }

    pub(super) async fn rename_project_entry(
        &self,
        project_id: ProjectId,
        request: &RenameEntryRequest,
    ) -> Result<RenameEntryResponse> {
        self.status_json(
            post(paths::project_rename(project_id)).json(request),
            "rename project entry request",
            "rename project entry failed",
            "decode renamed project entry",
        )
        .await
    }

    pub(super) async fn copy_project_entry(
        &self,
        project_id: ProjectId,
        request: &CopyEntryRequest,
    ) -> Result<CopyEntryResponse> {
        self.status_json(
            post(paths::project_copy(project_id)).json(request),
            "copy project entry request",
            "copy project entry failed",
            "decode copied project entry",
        )
        .await
    }

    pub(super) async fn list_workspace_media(
        &self,
        scope: WorkspaceScope,
        query: &MediaQuery,
    ) -> Result<MediaEnvelope> {
        self.status_json(
            get(scope.media_path()).query(query),
            "workspace media request",
            "workspace media failed",
            "decode workspace media envelope",
        )
        .await
    }

    pub(super) async fn read_workspace_binary(
        &self,
        scope: WorkspaceScope,
        relative_path: &str,
    ) -> Result<Vec<u8>> {
        let git_scope = match scope {
            WorkspaceScope::Project(project_id) => GitScope::Project(project_id),
            WorkspaceScope::Run(run_id) => GitScope::Run(run_id),
        };
        let response = self
            .status_checked(
                get(scoped_binary_file_path(git_scope, relative_path)),
                "workspace binary request",
                "workspace binary failed",
            )
            .await?;
        Ok(response.body)
    }

    pub(super) async fn reveal_workspace_file(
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
        self.status_checked(
            post(path).json(&body),
            "reveal workspace file request",
            "reveal workspace file failed",
        )
        .await
        .map(drop)
    }

    pub(super) async fn resolve_run_absolute_path(
        &self,
        run_id: RunId,
        relative_path: impl Into<String>,
    ) -> Result<String> {
        self.status_json::<TaskRunAbsolutePathResponse>(
            get(paths::run_absolute_path(run_id)).query(&TaskRunFileQuery {
                relative_path: relative_path.into(),
            }),
            "resolve task-run absolute path request",
            "resolve task-run absolute path failed",
            "decode task-run absolute path",
        )
        .await
        .map(|response| response.absolute_path)
    }

    pub(super) async fn search_project(
        &self,
        project_id: ProjectId,
        query: &ProjectSearchQuery,
    ) -> Result<ProjectSearchResponse> {
        self.status_json(
            get(paths::project_search(project_id)).query(query),
            "project search request",
            "project search failed",
            "decode project search response",
        )
        .await
    }

    pub(super) async fn list_project_git_branches(
        &self,
        project_id: ProjectId,
    ) -> Result<BranchListResponse> {
        self.status_json(
            get(paths::project_git_branches(project_id)),
            "project git branches request",
            "project git branches failed",
            "decode project git branches response",
        )
        .await
    }

    pub(super) async fn init_project_git(
        &self,
        project_id: ProjectId,
    ) -> Result<CurrentBranchResponse> {
        self.status_json(
            post(paths::project_git_init(project_id)),
            "project git init request",
            "project git init failed",
            "decode project git init response",
        )
        .await
    }

    pub(super) async fn git_status(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.json_response(get(scope.path("status")), "git status")
            .await
    }

    pub(super) async fn git_decorated_tree(
        &self,
        scope: GitScope,
    ) -> Result<DecoratedTreeResponse> {
        self.json_response(get(scope.path("decorated-tree")), "git decorated tree")
            .await
    }

    pub(super) async fn git_branches(&self, scope: GitScope) -> Result<BranchListResponse> {
        self.json_response(get(scope.path("branches")), "git branches")
            .await
    }

    pub(super) async fn git_stage(
        &self,
        scope: GitScope,
        paths_to_stage: Vec<String>,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            post(scope.path("stage")).json(&StageRequest {
                paths: paths_to_stage,
            }),
            "git stage",
        )
        .await
    }

    pub(super) async fn git_unstage(
        &self,
        scope: GitScope,
        paths_to_unstage: Vec<String>,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            post(scope.path("unstage")).json(&UnstageRequest {
                paths: paths_to_unstage,
            }),
            "git unstage",
        )
        .await
    }

    pub(super) async fn git_commit(
        &self,
        scope: GitScope,
        message: impl Into<String>,
    ) -> Result<CommitResponse> {
        self.json_response(
            post(scope.path("commit"))
                .json(&CommitRequest {
                    message: message.into(),
                })
                .git_paced(),
            "git commit",
        )
        .await
    }

    pub(super) async fn git_diff(
        &self,
        scope: GitScope,
        query: &DiffQuery,
    ) -> Result<WorkingDiffResponse> {
        self.json_response(get(scope.path("diff")).query(query), "git diff")
            .await
    }

    pub(super) async fn git_push(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.git_status_action(scope, "push", "git push").await
    }

    pub(super) async fn git_pull(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.git_status_action(scope, "pull", "git pull").await
    }

    pub(super) async fn git_discard_all(&self, scope: GitScope) -> Result<GitStatusResponse> {
        self.git_status_action(scope, "discard", "git discard")
            .await
    }

    async fn git_status_action(
        &self,
        scope: GitScope,
        operation: &str,
        label: &str,
    ) -> Result<GitStatusResponse> {
        self.json_response(post(scope.path(operation)).git_paced(), label)
            .await
    }

    pub(super) async fn git_discard_files(
        &self,
        scope: GitScope,
        paths_to_discard: Vec<String>,
    ) -> Result<GitStatusResponse> {
        self.json_response(
            post(scope.path("discard-files"))
                .json(&DiscardFilesRequest {
                    paths: paths_to_discard,
                })
                .git_paced(),
            "git discard files",
        )
        .await
    }

    pub(crate) async fn start_execution_session(
        &self,
        request: &backend_protocol::StartExecutionSessionRequest,
    ) -> Result<backend_protocol::StartExecutionSessionResponse> {
        self.session_json_response(
            post(paths::EXECUTIONS_CLAUDE).json(request).git_paced(),
            "start execution session",
        )
        .await
    }

    pub(super) async fn update_task_run_git(
        &self,
        run_id: RunId,
        request: &backend_protocol::UpdateGitRequest,
    ) -> Result<backend_protocol::TaskRunEnvelope> {
        self.json_response(
            patch(paths::run_git_metadata(run_id)).json(request),
            "update task run git",
        )
        .await
    }

    pub(super) async fn merge_run(
        &self,
        run_id: RunId,
        request: &MergeTaskRunRequest,
    ) -> Result<MergeTaskRunResponse> {
        self.json_response(
            post(paths::run_merge(run_id)).json(request).git_paced(),
            "run merge",
        )
        .await
    }

    pub(super) async fn rebase_run(
        &self,
        run_id: RunId,
        request: &RebaseTaskRunRequest,
    ) -> Result<RebaseTaskRunResponse> {
        self.json_response(
            post(paths::run_rebase(run_id)).json(request).git_paced(),
            "run rebase",
        )
        .await
    }

    pub(super) async fn run_branch_status(&self, run_id: RunId) -> Result<BranchStatusResponse> {
        self.json_response(get(paths::run_branch_status(run_id)), "run branch status")
            .await
    }

    pub(super) async fn abort_run_conflicts(&self, run_id: RunId) -> Result<()> {
        self.empty_response(
            post(paths::run_abort_conflicts(run_id)).git_paced(),
            "abort run conflicts",
        )
        .await
    }

    pub(super) async fn list_skills(
        &self,
        workspace_path: Option<String>,
    ) -> Result<SkillsEnvelope> {
        self.status_json(
            get(paths::SKILLS).query(&backend_protocol::ListSkillsQuery { workspace_path }),
            "skills request",
            "skills request failed",
            "decode skills envelope",
        )
        .await
    }

    pub(crate) async fn upload_image(
        &self,
        upload: &ImageUploadMultipart,
    ) -> Result<ImageEnvelope> {
        self.upload_image_at(paths::IMAGES_UPLOAD.to_string(), upload)
            .await
    }

    pub(super) async fn image_metadata(
        &self,
        path: impl Into<String>,
    ) -> Result<ImageMetadataResponse> {
        self.status_json(
            get(paths::IMAGES_METADATA).query(&MetadataQuery { path: path.into() }),
            "image metadata request",
            "image metadata request failed",
            "decode image metadata response",
        )
        .await
    }

    pub(super) async fn upload_task_image(
        &self,
        task_id: TaskId,
        upload: &ImageUploadMultipart,
    ) -> Result<ImageEnvelope> {
        self.upload_image_at(paths::task_image_upload(task_id), upload)
            .await
    }

    pub(super) async fn upload_run_image(
        &self,
        run_id: RunId,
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
        if let Some(mime_type) = &upload.mime_type {
            if !valid_mime(mime_type) {
                return Err(anyhow!("{mime_type:?} is not a MIME type"))
                    .context("invalid image MIME type");
            }
        }
        let form = Multipart::new().file(
            "image",
            &upload.file_name,
            upload.mime_type.as_deref(),
            &upload.bytes,
        );
        self.status_json(
            post(path).multipart(form),
            "image upload request",
            "image upload failed",
            "decode image envelope",
        )
        .await
    }

    pub(super) async fn delete_image(&self, image_id: uuid::Uuid) -> Result<()> {
        self.status_checked(
            delete(paths::image(image_id)),
            "delete image request",
            "delete image failed",
        )
        .await
        .map(drop)
    }

    pub(crate) async fn send_task_message(
        &self,
        task_id: TaskId,
        body: &SendTaskMessageRequest,
    ) -> Result<StartedExecution> {
        self.session_json_response(
            post(paths::task_messages(task_id)).json(body).git_paced(),
            "send task message",
        )
        .await
    }

    pub(super) async fn task_last_message(
        &self,
        task_id: TaskId,
    ) -> Result<TaskLastMessageResponse> {
        self.status_json(
            get(paths::task_last_message(task_id)),
            "task last-message request",
            "task last-message request failed",
            "decode task last-message response",
        )
        .await
    }

    pub(super) async fn task_exchange_turns(
        &self,
        task_id: TaskId,
    ) -> Result<TaskExchangeTurnsResponse> {
        self.status_json(
            get(paths::task_exchanges(task_id)),
            "task exchanges request",
            "task exchanges request failed",
            "decode task exchanges response",
        )
        .await
    }

    pub(super) async fn task_session_exchange(
        &self,
        task_id: TaskId,
        session_id: uuid::Uuid,
    ) -> Result<TaskLastMessageResponse> {
        self.status_json(
            get(paths::task_session_exchange(task_id, session_id)),
            "task session exchange request",
            "task session exchange request failed",
            "decode task session exchange response",
        )
        .await
    }

    pub(super) async fn task_context_refs(
        &self,
        task_id: TaskId,
    ) -> Result<TaskContextRefsEnvelope> {
        self.status_json(
            get(paths::task_context_refs(task_id)),
            "task context-refs request",
            "task context-refs request failed",
            "decode task context-refs response",
        )
        .await
    }

    pub(super) async fn task_referenced_by(
        &self,
        task_id: TaskId,
    ) -> Result<TaskContextRefsEnvelope> {
        self.status_json(
            get(paths::task_referenced_by(task_id)),
            "task referenced-by request",
            "task referenced-by request failed",
            "decode task referenced-by response",
        )
        .await
    }

    pub(super) async fn task_pending_question(
        &self,
        task_id: TaskId,
    ) -> Result<backend_protocol::TaskPendingQuestionResponse> {
        self.status_json(
            get(paths::task_pending_question(task_id)),
            "task pending-question request",
            "task pending-question request failed",
            "decode task pending-question response",
        )
        .await
    }

    pub(super) async fn respond_approval(
        &self,
        approval_id: &str,
        body: &backend_protocol::ApprovalResponse,
    ) -> Result<backend_protocol::ApprovalStatusResponse> {
        self.status_json(
            post(paths::approval_respond(approval_id)).json(body),
            "approval response request",
            "approval response failed",
            "decode approval response status",
        )
        .await
    }

    pub(super) async fn fork_task_latest(
        &self,
        task_id: TaskId,
        workspace: Option<backend_protocol::ForkWorkspace>,
    ) -> Result<backend_protocol::ForkResponse> {
        self.session_json_response(
            post(paths::task_fork(task_id))
                .json(&backend_protocol::ForkRequest { workspace })
                .git_paced(),
            "fork latest task",
        )
        .await
    }

    pub(super) async fn fork_task_run(
        &self,
        run_id: RunId,
        workspace: Option<backend_protocol::ForkWorkspace>,
    ) -> Result<backend_protocol::ForkResponse> {
        self.session_json_response(
            post(paths::run_fork(run_id))
                .json(&backend_protocol::ForkRequest { workspace })
                .git_paced(),
            "fork task run",
        )
        .await
    }

    pub(super) async fn get_task_run_with_task(
        &self,
        run_id: RunId,
    ) -> Result<backend_protocol::TaskRunTaskProjectResponse> {
        self.status_json(
            get(paths::run_with_task(run_id)),
            "task run with task request",
            "task run with task request failed",
            "decode task run with task response",
        )
        .await
    }

    pub(crate) async fn archived_worktrees(
        &self,
    ) -> Result<server_contract::ArchivedWorktreesEnvelope> {
        self.json_response(get(ARCHIVED_WORKTREES), "archived_worktrees")
            .await
    }

    pub(crate) async fn update_archived_worktree_limit(
        &self,
        request: &server_contract::UpdateArchivedWorktreeLimitRequest,
    ) -> Result<server_contract::ArchivedWorktreesEnvelope> {
        self.json_response(
            put(ARCHIVED_WORKTREES).json(request),
            "update_archived_worktree_limit",
        )
        .await
    }

    pub(crate) async fn update_merge_auto_archive(
        &self,
        request: &server_contract::UpdateMergeAutoArchiveRequest,
    ) -> Result<server_contract::ArchivedWorktreesEnvelope> {
        self.json_response(
            put(MERGE_AUTO_ARCHIVE).json(request),
            "update_merge_auto_archive",
        )
        .await
    }

    /// One page of the session list (the archive and search lists).
    pub(crate) async fn session_list(
        &self,
        query: &server_contract::SessionListQuery,
    ) -> Result<server_contract::SessionPage> {
        self.json_response(get(SESSION_LIST).query(query), "session_list")
            .await
    }

    /// What deleting the task would remove.
    pub(crate) async fn task_delete_plan(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::SessionDeletePlan> {
        self.json_response(
            get(format!("/rpc/tasks/{task_id}/delete-plan")).git_paced(),
            "task_delete_plan",
        )
        .await
    }

    pub(crate) async fn delete_task(&self, task_id: TaskId) -> Result<()> {
        self.status_checked(
            delete(paths::task(task_id)).git_paced(),
            "delete task request",
            "delete task failed",
        )
        .await
        .map(drop)
    }

    pub(crate) async fn list_task_runs(
        &self,
        task_id: TaskId,
    ) -> Result<server_contract::TaskRunsResponse> {
        self.json_response(get(paths::task_runs(task_id)), "task runs")
            .await
    }

    pub(crate) async fn get_project(&self, project_id: ProjectId) -> Result<Project> {
        let envelope: ProjectEnvelope = self
            .status_json(
                get(paths::project(project_id)),
                "project request",
                "project request failed",
                "decode project envelope",
            )
            .await?;
        Ok(envelope.into())
    }

    pub(crate) async fn automations(&self) -> Result<server_contract::AutomationList> {
        self.json_response(get(paths::AUTOMATIONS), "automations")
            .await
    }

    pub(crate) async fn automation(
        &self,
        id: server_contract::AutomationId,
    ) -> Result<server_contract::AutomationDetail> {
        self.json_response(get(paths::automation(id)), "automation")
            .await
    }

    pub(crate) async fn create_automation(
        &self,
        request: &server_contract::CreateAutomationRequest,
    ) -> Result<server_contract::Automation> {
        self.json_response(post(paths::AUTOMATIONS).json(request), "create automation")
            .await
    }

    pub(crate) async fn update_automation(
        &self,
        id: server_contract::AutomationId,
        patch_request: &server_contract::UpdateAutomationRequest,
    ) -> Result<server_contract::Automation> {
        self.json_response(
            patch(paths::automation(id)).json(patch_request),
            "update automation",
        )
        .await
    }

    pub(crate) async fn delete_automation(&self, id: server_contract::AutomationId) -> Result<()> {
        self.empty_response(delete(paths::automation(id)), "delete automation")
            .await
    }

    pub(crate) async fn run_automation(
        &self,
        id: server_contract::AutomationId,
    ) -> Result<server_contract::AutomationRun> {
        self.json_response(post(paths::automation_run(id)), "run automation")
            .await
    }

    pub(crate) async fn mark_automation_read(
        &self,
        id: server_contract::AutomationId,
    ) -> Result<server_contract::Automation> {
        self.json_response(post(paths::automation_read(id)), "mark automation read")
            .await
    }

    pub(crate) async fn update_task_status(
        &self,
        task_id: TaskId,
        status: backend_protocol::TaskStatus,
    ) -> Result<Task> {
        let envelope: TaskEnvelope = self
            .status_json(
                patch(paths::task_status(task_id))
                    .json(&backend_protocol::UpdateTaskStatusRequest { status }),
                "update task status request",
                "update task status failed",
                "decode updated task envelope",
            )
            .await?;
        Ok(envelope.task)
    }

    pub(super) async fn update_task_title(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
    ) -> Result<Task> {
        let envelope: TaskEnvelope = self
            .session_json_response(
                patch(paths::task_title(task_id)).json(&backend_protocol::UpdateTaskTitleRequest {
                    title: title.into(),
                }),
                "update task title",
            )
            .await?;
        Ok(envelope.task)
    }

    /// A run that finished before the request is already stopped, so a 404
    /// is success.
    pub(crate) async fn cancel_task(&self, task_id: TaskId) -> Result<()> {
        let response = self
            .send(post(paths::task_cancel(task_id)))
            .await
            .context("cancel task request")?;
        if !is_success(&response) && response.status != 404 {
            bail!("cancel task failed: {}", Status(response.status));
        }
        Ok(())
    }

    pub(super) async fn withdraw_queued_message(
        &self,
        task_id: TaskId,
        item_id: uuid::Uuid,
    ) -> Result<()> {
        self.empty_response(
            delete(paths::session_queue_item(task_id, item_id)),
            "withdraw queued message",
        )
        .await
    }

    pub(crate) async fn queue_task_message(
        &self,
        task_id: TaskId,
        body: &SendTaskMessageRequest,
    ) -> Result<QueueTaskMessageResponse> {
        self.status_json(
            post(paths::session_queue(task_id)).json(body),
            "queue task message request",
            "queue task message failed",
            "decode queued message",
        )
        .await
    }

    pub(super) async fn edit_queued_message(
        &self,
        task_id: TaskId,
        item_id: uuid::Uuid,
        prompt: &str,
    ) -> Result<()> {
        self.empty_response(
            patch(paths::session_queue_item(task_id, item_id))
                .json(&serde_json::json!({ "prompt": prompt })),
            "edit queued message",
        )
        .await
    }

    pub(super) async fn reorder_session_queue(
        &self,
        task_id: TaskId,
        item_ids: &[uuid::Uuid],
    ) -> Result<()> {
        self.empty_response(
            put(paths::session_queue(task_id)).json(&serde_json::json!({ "item_ids": item_ids })),
            "reorder session queue",
        )
        .await
    }

    pub(super) async fn send_queued_message_now(
        &self,
        task_id: TaskId,
        item_id: uuid::Uuid,
    ) -> Result<SendQueuedMessageNowResponse> {
        self.status_json(
            post(paths::session_queue_item_send(task_id, item_id)),
            "send queued message request",
            "send queued message failed",
            "decode send queued message",
        )
        .await
    }

    pub(super) async fn cancel_task_run(&self, run_id: RunId) -> Result<()> {
        self.status_checked(
            post(paths::run_cancel(run_id)),
            "cancel task run request",
            "cancel task run failed",
        )
        .await
        .map(drop)
    }

    pub(super) async fn get_ui_state_envelope(&self) -> Result<UiStateEnvelope> {
        self.status_json(
            get(paths::UI_STATE),
            "ui-state request",
            "ui-state request failed",
            "decode ui-state envelope",
        )
        .await
    }

    pub(super) async fn update_ui_state_envelope(
        &self,
        patch_body: &UiStatePatch,
    ) -> Result<UiStateEnvelope> {
        self.status_json(
            put(paths::UI_STATE).json(patch_body),
            "update ui-state request",
            "update ui-state failed",
            "decode updated ui-state envelope",
        )
        .await
    }

    pub(super) async fn agent_launch_settings(
        &self,
    ) -> Result<backend_protocol::AgentLaunchSettingsEnvelope> {
        self.json_response(
            get("/rpc/executor/launch-settings"),
            "agent_launch_settings",
        )
        .await
    }

    pub(super) async fn update_agent_launch_settings(
        &self,
        request: &backend_protocol::UpdateAgentLaunchSettingsRequest,
    ) -> Result<backend_protocol::AgentLaunchSettingsEnvelope> {
        self.session_json_response(
            put("/rpc/executor/launch-settings").json(request),
            "update_agent_launch_settings",
        )
        .await
    }

    pub(super) async fn mobile_interfaces(
        &self,
    ) -> Result<backend_protocol::MobileInterfacesResponse> {
        self.json_response(get("/rpc/mobile/interfaces"), "mobile_interfaces")
            .await
    }

    pub(super) async fn mobile_address_preference(
        &self,
    ) -> Result<backend_protocol::MobileAddressPreference> {
        self.json_response(
            get("/rpc/mobile/address-preference"),
            "mobile_address_preference",
        )
        .await
    }

    pub(super) async fn update_mobile_address_preference(
        &self,
        request: &backend_protocol::MobileAddressPreference,
    ) -> Result<backend_protocol::MobileAddressPreference> {
        self.json_response(
            put("/rpc/mobile/address-preference").json(request),
            "update_mobile_address_preference",
        )
        .await
    }

    pub(super) async fn mobile_devices(&self) -> Result<backend_protocol::MobileDevicesResponse> {
        self.json_response(get("/rpc/mobile/devices"), "mobile_devices")
            .await
    }

    pub(super) async fn mobile_pairing_offer(
        &self,
        request: &backend_protocol::PairingOfferRequest,
    ) -> Result<backend_protocol::PairingOfferResponse> {
        self.json_response(
            post("/rpc/mobile/pairing-offer").json(request),
            "mobile_pairing_offer",
        )
        .await
    }

    pub(super) async fn revoke_mobile_device(&self, device_id: uuid::Uuid) -> Result<()> {
        self.empty_response(
            delete(format!("/rpc/mobile/devices/{device_id}")),
            "revoke_mobile_device",
        )
        .await
    }

    pub(super) async fn cloud_status(&self) -> Result<backend_protocol::CloudStatus> {
        self.json_response(get("/rpc/cloud/status"), "cloud_status")
            .await
    }

    /// Check credentials after an explicit Cloud action, even before opting in.
    pub(super) async fn cloud_status_for_action(&self) -> Result<backend_protocol::CloudStatus> {
        self.json_response(
            get("/rpc/cloud/status?check_credentials=true"),
            "cloud_status",
        )
        .await
    }

    pub(super) async fn cloud_login(&self) -> Result<()> {
        self.cloud_action("/rpc/cloud/login", "cloud_login").await
    }

    pub(super) async fn cloud_logout(&self) -> Result<()> {
        self.cloud_action("/rpc/cloud/logout", "cloud_logout").await
    }

    pub(super) async fn cloud_cancel(&self) -> Result<()> {
        self.cloud_action("/rpc/cloud/cancel", "cloud_cancel").await
    }

    async fn cloud_action(&self, path: &str, operation: &str) -> Result<()> {
        self.status_checked(
            post(path),
            &format!("{operation} request"),
            &format!("{operation} failed"),
        )
        .await
        .map(drop)
    }

    pub(super) async fn set_task_icon(&self, task_id: TaskId, icon: Option<&str>) -> Result<Task> {
        let envelope: TaskEnvelope = self
            .json_response(
                post(format!("/rpc/tasks/{task_id}/icon"))
                    .json(&serde_json::json!({ "icon": icon })),
                "set_task_icon",
            )
            .await?;
        Ok(envelope.task)
    }

    pub(super) async fn cloud_session(
        &self,
        task_id: TaskId,
    ) -> Result<backend_protocol::SessionLocationResponse> {
        self.json_response(
            get(format!("/rpc/cloud/sessions/{task_id}")),
            "cloud_session",
        )
        .await
    }

    /// The configured remote hosts, each probed for its status.
    pub(super) async fn remote_hosts(&self) -> Result<Vec<backend_protocol::RemoteHost>> {
        self.json_response(get(paths::REMOTE_HOSTS), "remote_hosts")
            .await
    }

    /// Adds a remote host; the server probes it with the key before saving.
    pub(super) async fn add_remote_host(
        &self,
        host: &backend_protocol::AddRemoteHost,
    ) -> Result<backend_protocol::RemoteHost> {
        self.json_response(post(paths::REMOTE_HOSTS).json(host), "add_remote_host")
            .await
    }

    pub(super) async fn update_remote_host(
        &self,
        id: backend_protocol::RemoteHostId,
        update: &backend_protocol::UpdateRemoteHost,
    ) -> Result<backend_protocol::RemoteHost> {
        self.json_response(
            patch(format!("{}/{id}", paths::REMOTE_HOSTS)).json(update),
            "update_remote_host",
        )
        .await
    }

    pub(super) async fn remove_remote_host(
        &self,
        id: backend_protocol::RemoteHostId,
    ) -> Result<()> {
        self.empty_response(
            delete(format!("{}/{id}", paths::REMOTE_HOSTS)),
            "remove_remote_host",
        )
        .await
    }

    pub(super) async fn check_remote_host(
        &self,
        id: backend_protocol::RemoteHostId,
    ) -> Result<backend_protocol::RemoteHostStatus> {
        let check: backend_protocol::RemoteHostCheck = self
            .json_response(
                post(format!("{}/{id}/check", paths::REMOTE_HOSTS)),
                "check_remote_host",
            )
            .await?;
        Ok(check.status)
    }

    /// Whether a running remote turn still has its host's event stream;
    /// `None` once the run is not a running turn on a host (it ended).
    pub(super) async fn remote_turn_connection(
        &self,
        run_id: RunId,
    ) -> Result<Option<backend_protocol::RemoteTurnConnection>> {
        let operation = "remote_turn_connection";
        match self
            .unless_gone(
                get(format!("{}/turns/{run_id}", paths::REMOTE_HOSTS)),
                operation,
            )
            .await?
        {
            Some(response) => decode(&response)
                .map(Some)
                .with_context(|| format!("decode {operation} response")),
            None => Ok(None),
        }
    }

    /// The composer's Reconnect: the turn polls its host now. `false` when
    /// the run already ended.
    pub(super) async fn reconnect_remote_turn(&self, run_id: RunId) -> Result<bool> {
        Ok(self
            .unless_gone(
                post(format!("{}/turns/{run_id}/reconnect", paths::REMOTE_HOSTS)),
                "reconnect_remote_turn",
            )
            .await?
            .is_some())
    }

    pub(super) async fn cloud_waiting_result(
        &self,
        task_id: TaskId,
    ) -> Result<Option<CloudWaitingResult>> {
        self.json_response(
            get(format!("/rpc/cloud/sessions/{task_id}/waiting-result")),
            "cloud_waiting_result",
        )
        .await
    }

    pub(super) async fn resolve_cloud_result(
        &self,
        task_id: TaskId,
        task_run_id: RunId,
        choice: CloudResultChoice,
    ) -> Result<CloudResolution> {
        self.json_response(
            post(format!(
                "/rpc/cloud/sessions/{task_id}/waiting-result/resolution"
            ))
            .json(&serde_json::json!({ "task_run_id": task_run_id, "choice": choice }))
            .git_paced(),
            "resolve_cloud_result",
        )
        .await
    }

    pub(super) async fn move_cloud_session(
        &self,
        task_id: TaskId,
        location: ExecutionLocation,
    ) -> Result<()> {
        let _: serde_json::Value = self
            .json_response(
                post(format!("/rpc/cloud/sessions/{task_id}/location"))
                    .json(&serde_json::json!({ "location": location })),
                "move_cloud_session",
            )
            .await?;
        Ok(())
    }

    pub(super) async fn cloud_screen(
        &self,
        task_id: TaskId,
    ) -> Result<backend_protocol::CloudScreenResponse> {
        self.json_response(
            post(format!("/rpc/cloud/sessions/{task_id}/screen")).git_paced(),
            "cloud_screen",
        )
        .await
    }

    pub(super) async fn cloud_agent_sign_in_status(
        &self,
        task_id: TaskId,
    ) -> Result<backend_protocol::AgentSignInStatusResponse> {
        self.json_response(
            get(format!("/rpc/cloud/sessions/{task_id}/agent-sign-in")),
            "cloud_agent_sign_in_status",
        )
        .await
    }

    pub(super) async fn cloud_agent_sign_in_start(
        &self,
        task_id: TaskId,
        agent: &str,
    ) -> Result<backend_protocol::AgentSignInFlowResponse> {
        self.json_response(
            post(format!(
                "/rpc/cloud/sessions/{task_id}/agent-sign-in/{agent}/start"
            ))
            .git_paced(),
            "cloud_agent_sign_in_start",
        )
        .await
    }

    pub(super) async fn cloud_agent_sign_in_code(
        &self,
        task_id: TaskId,
        agent: &str,
        code: &str,
    ) -> Result<backend_protocol::AgentSignInFlowResponse> {
        self.json_response(
            post(format!(
                "/rpc/cloud/sessions/{task_id}/agent-sign-in/{agent}/code"
            ))
            .json(&serde_json::json!({ "code": code })),
            "cloud_agent_sign_in_code",
        )
        .await
    }

    pub(super) async fn cloud_agent_sign_in_cancel(
        &self,
        task_id: TaskId,
        agent: &str,
    ) -> Result<()> {
        self.cloud_action(
            &format!("/rpc/cloud/sessions/{task_id}/agent-sign-in/{agent}/cancel"),
            "cloud_agent_sign_in_cancel",
        )
        .await
    }
}
