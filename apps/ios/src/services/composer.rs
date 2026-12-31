//! What a composer needs besides the sessions themselves: the agents and the
//! model catalogue, the default runtime, the branches for "From", the context
//! sources of the + sheet (skills, files), the photos it uploads, and the
//! message it sends.
use super::projects::ProjectsService;
use super::sessions::{ComposerReference, ExecutionLocation, ReferenceKind};
use super::{decode_json, Client};
use crate::api::ApiError;
use domain_rules::prompt_markup::{compose_prompt, file_tag, session_tag, skill_tag};
use mobile_link::client::RawRequest;
use mobile_link::routes::{self, DeviceRoute, HttpMethod};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use server_contract::operator::api::SessionView;
use server_contract::operator::routes::SESSION;
use server_contract::operator::ErrorCode;
use server_contract::{
    ContextRefRequest, ReasoningEffort, RemoteHostDetails, RemoteHostStatus,
    SendTaskMessageRequest, SessionLocationResponse, SpeedMode, TaskMessageMode,
};
use std::sync::Arc;
use tokio::sync::OnceCell;

/// The coding agent a session runs on (`ExecutorKind` on the server). Unknown
/// values stay readable without relabelling their sessions as the default agent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentKind(pub String);

impl AgentKind {
    pub fn claude_code() -> Self {
        Self("CLAUDE_CODE".into())
    }

    /// Choices this app offers, in the desktop's order.
    pub fn all() -> Vec<Self> {
        [
            "CLAUDE_CODE",
            "CODEX",
            "PI",
            "GEMINI",
            "GROK",
            "ANTIGRAVITY",
            "HERMES",
        ]
        .into_iter()
        .map(|raw| Self(raw.into()))
        .collect()
    }

    pub fn raw(&self) -> &str {
        &self.0
    }

    pub fn display_name(&self) -> String {
        match self.0.as_str() {
            "CLAUDE_CODE" => "Claude Code",
            "CODEX" => "Codex",
            "PI" => "pi",
            "GEMINI" => "Gemini",
            "GROK" => "Grok",
            "ANTIGRAVITY" => "Antigravity",
            "HERMES" => "Hermes",
            other => return other.to_owned(),
        }
        .to_owned()
    }

    /// The canonical cloud image carries only these three CLIs.
    pub fn runs_in_cloud(&self) -> bool {
        matches!(self.0.as_str(), "CLAUDE_CODE" | "CODEX" | "PI")
    }
}

/// A launcher's Work in row. Only the name and location reach the chip and header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationOption {
    pub location: ExecutionLocation,
    pub name: String,
    pub enabled: bool,
}

fn host_available(details: &RemoteHostDetails) -> bool {
    details.host.enabled && details.host.status == RemoteHostStatus::Connected
}

pub fn location_options(
    cloud_available: bool,
    agent: &AgentKind,
    hosts: &[RemoteHostDetails],
) -> Vec<LocationOption> {
    let mut rows = vec![LocationOption {
        location: ExecutionLocation::Computer,
        name: "This Mac".into(),
        enabled: true,
    }];
    if cloud_available {
        rows.push(LocationOption {
            location: ExecutionLocation::Cloud,
            name: "Cloud".into(),
            enabled: agent.runs_in_cloud(),
        });
    }
    rows.extend(
        hosts
            .iter()
            .filter(|h| h.host.enabled)
            .map(|h| LocationOption {
                location: ExecutionLocation::RemoteHost(h.host.id),
                name: h.host.name.clone(),
                enabled: host_available(h),
            }),
    );
    rows
}

/// `executor_profile_id` of a message: the contract's executor profile with
/// the agent under the desktop's own name, so an agent a newer desktop added
/// still goes through an older phone.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProfileSelection {
    pub executor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedMode>,
}

/// Reasoning effort; the wire name of Extra High is `xhigh`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
    Persistent,
}

impl Effort {
    pub const LOW_TO_MAX: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    pub fn low_to_ultra() -> Vec<Self> {
        let mut all = Self::LOW_TO_MAX.to_vec();
        all.push(Self::Ultra);
        all
    }

    pub fn low_to_persistent() -> Vec<Self> {
        let mut all = Self::low_to_ultra();
        all.push(Self::Persistent);
        all
    }

    pub fn raw(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
            Self::Persistent => "persistent",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::low_to_persistent()
            .into_iter()
            .find(|e| e.raw() == raw)
    }

    fn wire(self) -> ReasoningEffort {
        match self {
            Self::Low => ReasoningEffort::Low,
            Self::Medium => ReasoningEffort::Medium,
            Self::High => ReasoningEffort::High,
            Self::XHigh => ReasoningEffort::Xhigh,
            Self::Max => ReasoningEffort::Max,
            Self::Ultra => ReasoningEffort::Ultra,
            Self::Persistent => ReasoningEffort::Persistent,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::XHigh => "Extra High",
            Self::Max => "Max",
            Self::Ultra => "Ultra",
            Self::Persistent => "Persistent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Speed {
    Fast,
}

/// One entry of the model picker.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModelOption {
    pub label: String,
    pub value: String,
    pub agent: AgentKind,
    pub description: String,
    pub efforts: Vec<Effort>,
    pub supports_fast_speed: bool,
}

impl ModelOption {
    /// The picker's search: label, value or description, case-insensitive.
    pub fn search<'a>(models: &'a [ModelOption], query: &str) -> Vec<&'a ModelOption> {
        let needle = query.trim().to_lowercase();
        models
            .iter()
            .filter(|m| {
                needle.is_empty()
                    || [&m.label, &m.value, &m.description]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&needle))
            })
            .collect()
    }
}

fn from_catalog_model(model: server_contract::model_catalog::AgentModelOption) -> ModelOption {
    ModelOption {
        label: model.label,
        value: model.value,
        agent: AgentKind(model.executor.to_string()),
        description: model.description.unwrap_or_default(),
        efforts: model
            .effort_levels
            .iter()
            .filter_map(|raw| Effort::parse(raw))
            .collect(),
        supports_fast_speed: model.speed_modes.iter().any(|mode| mode == "fast"),
    }
}

/// Static aliases and bundled model catalogs shared with the desktop picker,
/// before live catalogs are fetched from the desktop.
pub fn static_models() -> Vec<ModelOption> {
    server_contract::model_catalog::picker_models(&[], &[])
        .into_iter()
        .map(from_catalog_model)
        .collect()
}

/// What a new session (or a session's next turn) runs with.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RuntimeChoice {
    pub agent: AgentKind,
    /// The model's label; None is the agent's default.
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub speed: Option<Speed>,
}

impl RuntimeChoice {
    pub fn new(agent: AgentKind) -> Self {
        Self {
            agent,
            model: None,
            effort: None,
            speed: None,
        }
    }

    pub fn resolve_label(&mut self, models: &[ModelOption]) {
        if let Some(option) = models
            .iter()
            .find(|m| m.agent == self.agent && Some(&m.value) == self.model.as_ref())
        {
            self.model = Some(option.label.clone());
        }
    }

    fn option<'a>(&self, models: &'a [ModelOption]) -> Option<&'a ModelOption> {
        models
            .iter()
            .find(|m| m.agent == self.agent && Some(&m.label) == self.model.as_ref())
    }

    /// With no known model, only the effort levels its executor supports.
    pub fn efforts(&self, models: &[ModelOption]) -> Vec<Effort> {
        if let Some(option) = self.option(models) {
            return option.efforts.clone();
        }
        match self.agent.raw() {
            "CLAUDE_CODE" | "CODEX" => Effort::LOW_TO_MAX.to_vec(),
            "GROK" => vec![Effort::Low, Effort::Medium, Effort::High, Effort::XHigh],
            _ => Vec::new(),
        }
    }

    pub fn supports_fast_speed(&self, models: &[ModelOption]) -> bool {
        self.option(models).is_some_and(|m| m.supports_fast_speed)
    }

    /// Picking a model also picks its agent and drops settings it does not take.
    pub fn pick(&mut self, option: &ModelOption) {
        self.model = Some(option.label.clone());
        self.agent = option.agent.clone();
        if self.effort.is_some_and(|e| !option.efforts.contains(&e)) {
            self.effort = None;
        }
        if !option.supports_fast_speed {
            self.speed = None;
        }
    }

    pub fn switch_runtime(&mut self, agent: AgentKind) {
        if agent != self.agent {
            *self = Self::new(agent);
        }
    }

    /// The model's name and the effort its label carries: a catalogue lists
    /// some models once per effort, as "Name (High)".
    fn model_parts(&self) -> Option<(&str, Option<Effort>)> {
        let label = self.model.as_deref()?;
        let split = label
            .strip_suffix(')')
            .and_then(|rest| rest.rsplit_once(" ("))
            .and_then(|(name, tail)| {
                let effort = Effort::low_to_persistent().into_iter().find(|effort| {
                    effort.label() == tail || effort.raw().eq_ignore_ascii_case(tail)
                })?;
                Some((name, Some(effort)))
            });
        Some(split.unwrap_or((label, None)))
    }

    /// The composer pill: the model's name, or the runtime's for its default.
    pub fn pill_label(&self) -> String {
        match self.model_parts() {
            Some((name, _)) => name.to_owned(),
            None => self.agent.display_name(),
        }
    }

    pub fn pill_secondary(&self) -> Option<String> {
        let parts: Vec<&str> = [
            self.effort
                .or(self.model_parts().and_then(|(_, effort)| effort))
                .map(Effort::label),
            (self.speed == Some(Speed::Fast)).then_some("Fast"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// What a new session works in: a worktree of its own, or the project's checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckoutMode {
    Worktree,
    CurrentCheckout,
}

impl CheckoutMode {
    pub const ALL: [Self; 2] = [Self::Worktree, Self::CurrentCheckout];

    pub fn from_worktree(use_worktree: bool) -> Self {
        if use_worktree {
            Self::Worktree
        } else {
            Self::CurrentCheckout
        }
    }

    pub fn uses_worktree(self) -> bool {
        self == Self::Worktree
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Worktree => "Worktree",
            Self::CurrentCheckout => "Current checkout",
        }
    }
}

/// The rows whose text contains `search`, ignoring case and surrounding space.
pub fn picker_rows<'a, Row>(
    rows: &'a [Row],
    search: &str,
    text: impl Fn(&Row) -> String,
) -> Vec<&'a Row> {
    let needle = search.trim().to_lowercase();
    rows.iter()
        .filter(|row| needle.is_empty() || text(row).to_lowercase().contains(&needle))
        .collect()
}

/// The branch a new worktree starts from: a chosen branch that still exists
/// stays; otherwise the checked-out one.
pub fn resolve_base_branch(previous: Option<&str>, branches: &[BranchOption]) -> Option<String> {
    if let Some(previous) = previous {
        if branches.iter().any(|b| b.name == previous) {
            return Some(previous.to_owned());
        }
    }
    branches
        .iter()
        .find(|b| b.is_current)
        .map(|b| b.name.clone())
        .or_else(|| previous.map(str::to_owned))
}

/// A branch the "From" sheet offers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BranchOption {
    pub name: String,
    pub is_current: bool,
}

/// The branches a project offers as "From", and whether its folder is a Git repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectBranches {
    pub is_repository: bool,
    pub branches: Vec<BranchOption>,
}

/// A skill the composer's `/` and Skills picker offer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Where it is installed, e.g. `~/.claude`.
    pub source: String,
}

/// skillSourceLabel of lib/skill-client.ts.
fn skill_source_label(source: &str) -> String {
    match source {
        "workspace_claude" => ".claude",
        "workspace_agents" => ".agents",
        "workspace_chro" => "workspace",
        "user_claude" => "~/.claude",
        "user_agents" => "~/.agents",
        "user_codex" => "~/.codex",
        other => other,
    }
    .to_owned()
}

/// `GET /rpc/executor/profile` (config.rs).
#[derive(Clone, Debug, Deserialize)]
pub struct ExecutorProfileRow {
    pub executor: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub speed: Option<String>,
}

#[derive(Deserialize)]
struct ProfileEnvelope {
    profile: ExecutorProfileRow,
}

/// The `@` picker's default suggestions (at-popover.tsx `DEFAULT_FILE_SUGGESTIONS`).
pub const DEFAULT_FILE_SUGGESTIONS: usize = 5;

#[derive(Clone)]
pub struct ComposerService {
    catalogue: Arc<OnceCell<Vec<ModelOption>>>,
    client: Client,
    projects: ProjectsService,
}

impl ComposerService {
    pub fn new(client: Client, projects: ProjectsService) -> Self {
        Self {
            client,
            projects,
            catalogue: Arc::default(),
        }
    }

    pub async fn remote_hosts(&self) -> Result<Vec<RemoteHostDetails>, ApiError> {
        const HOSTS: DeviceRoute = DeviceRoute {
            method: HttpMethod::Get,
            template: server_contract::paths::REMOTE_HOSTS,
        };
        self.client.json(RawRequest::route(&HOSTS, &[])).await
    }

    /// Recheck the destination before creating a session, since a sheet may
    /// have been open for a while or the default agent may have just arrived.
    pub async fn check_location(
        &self,
        location: ExecutionLocation,
        cloud: Option<&super::cloud::CloudAccess>,
    ) -> Result<(), ApiError> {
        let refusal = match location {
            ExecutionLocation::Computer => None,
            ExecutionLocation::Cloud => match cloud {
                Some(access) => access.refusal_to_run_in_cloud().await,
                None => Some(super::cloud::text::SIGN_IN_FIRST),
            },
            ExecutionLocation::RemoteHost(id) => {
                let hosts = self.remote_hosts().await?;
                let available = hosts.iter().any(|h| h.host.id == id && host_available(h));
                (!available).then_some("This host is unavailable. Choose another location.")
            }
        };
        match refusal {
            Some(message) => Err(ApiError::new(ErrorCode::InvalidRequest, message)),
            None => Ok(()),
        }
    }

    /// The Mac can move a session between turns. Only read its current location.
    pub async fn session_location(&self, session_id: &str) -> Result<Option<String>, ApiError> {
        const SESSION_LOCATION: DeviceRoute = DeviceRoute {
            method: HttpMethod::Get,
            template: "/rpc/cloud/sessions/:task_id",
        };
        let response: SessionLocationResponse = self
            .client
            .json(RawRequest::route(&SESSION_LOCATION, &[session_id]))
            .await?;
        Ok(match response.location {
            ExecutionLocation::Computer => None,
            ExecutionLocation::Cloud => Some("Cloud".into()),
            ExecutionLocation::RemoteHost(id) => Some(
                self.remote_hosts()
                    .await?
                    .into_iter()
                    .find(|h| h.host.id == id)
                    .map_or_else(|| "Remote host".into(), |h| h.host.name),
            ),
        })
    }

    pub fn cached_models(&self) -> Vec<ModelOption> {
        self.catalogue.get().cloned().unwrap_or_else(static_models)
    }

    /// Every model the desktop's picker offers, merging static aliases with the
    /// desktop's Codex, Grok, Antigravity and pi catalogs.
    pub async fn models(&self) -> Vec<ModelOption> {
        self.catalogue
            .get_or_init(|| self.fetch_models())
            .await
            .clone()
    }

    async fn fetch_models(&self) -> Vec<ModelOption> {
        #[derive(Deserialize)]
        struct Listed {
            value: String,
            label: String,
            #[serde(default)]
            provider: Option<String>,
        }
        let catalog = self
            .client
            .json::<Vec<server_contract::model_catalog::AgentModelOption>>(RawRequest::route(
                &routes::EXECUTOR_MODELS,
                &[],
            ));
        let pi = self
            .client
            .json::<Vec<Listed>>(RawRequest::route(&routes::EXECUTOR_PI_MODELS, &[]));
        let antigravity = self
            .client
            .json::<Vec<Listed>>(RawRequest::route(&routes::EXECUTOR_ANTIGRAVITY_MODELS, &[]));
        let (catalog, pi, antigravity) = futures::join!(catalog, pi, antigravity);
        let mut fetched = catalog.unwrap_or_default();
        fetched.extend(antigravity.unwrap_or_default().into_iter().map(|m| {
            server_contract::model_catalog::AgentModelOption::plain(
                server_contract::BaseCodingAgent::Antigravity,
                m.value,
                m.label,
            )
        }));
        let pi: Vec<server_contract::PiModelOption> = pi
            .unwrap_or_default()
            .into_iter()
            .map(|m| server_contract::PiModelOption {
                value: m.value,
                label: m.label,
                provider: m.provider.unwrap_or_default(),
            })
            .collect();
        server_contract::model_catalog::picker_models(&pi, &fetched)
            .into_iter()
            .map(from_catalog_model)
            .collect()
    }

    pub async fn profile(&self) -> Result<ExecutorProfileRow, ApiError> {
        let envelope: ProfileEnvelope = self
            .client
            .json(RawRequest::route(&routes::EXECUTOR_PROFILE, &[]))
            .await?;
        Ok(envelope.profile)
    }

    /// Settings → default agent, the model shown by its label.
    pub async fn default_runtime(&self) -> Result<RuntimeChoice, ApiError> {
        let profile = self.profile().await?;
        let agent = AgentKind(profile.executor);
        let mut runtime = RuntimeChoice {
            agent,
            model: profile.model,
            effort: profile.reasoning_effort.as_deref().and_then(Effort::parse),
            speed: (profile.speed.as_deref() == Some("fast")).then_some(Speed::Fast),
        };
        runtime.resolve_label(&self.cached_models());
        Ok(runtime)
    }

    /// Local branches, the checked-out one first (use-session-execution-options.ts).
    pub async fn branches(&self, project_id: &str) -> Result<ProjectBranches, ApiError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
            #[serde(default)]
            is_current: bool,
            #[serde(default)]
            is_remote: bool,
        }
        #[derive(Deserialize)]
        struct List {
            #[serde(default = "yes")]
            is_repository: bool,
            branches: Vec<Branch>,
        }
        fn yes() -> bool {
            true
        }
        let list: List = self
            .client
            .json(RawRequest::route(&routes::PROJECT_BRANCHES, &[project_id]))
            .await?;
        let local: Vec<Branch> = list.branches.into_iter().filter(|b| !b.is_remote).collect();
        let (current, others): (Vec<_>, Vec<_>) = local.into_iter().partition(|b| b.is_current);
        Ok(ProjectBranches {
            is_repository: list.is_repository,
            branches: current
                .into_iter()
                .chain(others)
                .map(|b| BranchOption {
                    name: b.name,
                    is_current: b.is_current,
                })
                .collect(),
        })
    }

    /// The skills the desktop finds for the project's folder.
    pub async fn skills(&self, project_id: &str) -> Result<Vec<SkillSummary>, ApiError> {
        #[derive(Deserialize)]
        struct Row {
            id: String,
            name: String,
            #[serde(default)]
            description: String,
            #[serde(default)]
            source: String,
        }
        #[derive(Deserialize)]
        struct List {
            skills: Vec<Row>,
        }
        let project = self.projects.row(project_id).await?;
        let list: List = self
            .client
            .json(
                RawRequest::route(&routes::SKILLS, &[])
                    .query("workspace_path", project.git_repo_path),
            )
            .await?;
        Ok(list
            .skills
            .into_iter()
            .map(|row| SkillSummary {
                id: row.id,
                name: row.name,
                description: row.description,
                source: skill_source_label(&row.source),
            })
            .collect())
    }

    /// A name search for `query`, or the repository's most relevant files when
    /// it is empty (project-client.ts).
    pub async fn files(&self, project_id: &str, query: &str) -> Result<Vec<String>, ApiError> {
        #[derive(Deserialize)]
        struct Found {
            path: String,
            #[serde(default)]
            is_file: bool,
        }
        #[derive(Deserialize)]
        struct Results {
            results: Vec<Found>,
        }
        let needle = query.trim();
        let mut request =
            RawRequest::route(&routes::PROJECT_SEARCH, &[project_id]).query("q", needle);
        if needle.is_empty() {
            request = request
                .query("files_only", "true")
                .query("limit", DEFAULT_FILE_SUGGESTIONS.to_string());
        }
        let results: Results = self.client.json(request).await?;
        Ok(results
            .results
            .into_iter()
            .filter(|r| r.is_file)
            .map(|r| r.path)
            .collect())
    }

    /// `executor_profile_id`: the runtime's executor and, when chosen, the
    /// model's value, effort and speed.
    pub async fn executor_profile(&self, runtime: &RuntimeChoice) -> ProfileSelection {
        let model = match &runtime.model {
            Some(label) => {
                let catalogue = self.cached_models();
                Some(
                    catalogue
                        .iter()
                        .find(|m| &m.label == label && m.agent == runtime.agent)
                        .map(|m| m.value.clone())
                        .unwrap_or_else(|| label.clone()),
                )
            }
            None => None,
        };
        ProfileSelection {
            executor: runtime.agent.raw().to_owned(),
            model,
            reasoning_effort: runtime.effort.map(Effort::wire),
            speed: runtime.speed.map(|Speed::Fast| SpeedMode::Fast),
        }
    }

    /// `POST /rpc/images/upload` (multipart field `image`): the photo's id
    /// goes with the message, its path into the prompt.
    pub async fn upload_image(
        &self,
        name: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> Result<UploadedImage, ApiError> {
        #[derive(Deserialize)]
        struct Image {
            id: String,
            file_path: String,
        }
        #[derive(Deserialize)]
        struct Envelope {
            image: Image,
        }
        let response = self
            .client
            .upload(
                RawRequest::route(&routes::IMAGES_UPLOAD, &[]),
                name,
                content_type,
                data,
            )
            .await?;
        let envelope: Envelope = decode_json(response)?;
        Ok(UploadedImage {
            id: envelope.image.id,
            name: name.to_owned(),
            path: envelope.image.file_path,
        })
    }

    /// The prompt and request body of `message` in `project_id`: skill pills
    /// carry the skill's name, the desktop's id comes from the project's skills.
    pub async fn payload(
        &self,
        project_id: &str,
        message: &ComposedMessage,
    ) -> Result<Payload, ApiError> {
        let names: Vec<&str> = message.skill_names().collect();
        let skills: Vec<(String, String)> = if names.is_empty() {
            Vec::new()
        } else {
            let available = self.skills(project_id).await?;
            names
                .into_iter()
                .filter_map(|name| available.iter().find(|s| s.name == name))
                .map(|s| (s.id.clone(), s.name.clone()))
                .collect()
        };
        let prompt = build_prompt(
            message.text.trim(),
            &message.references,
            &skills,
            &message.images,
        );
        let profile = self.executor_profile(&message.runtime).await;
        let image_ids = if message.images.is_empty() {
            None
        } else {
            let ids = message.images.iter().map(|image| {
                image.id.parse().map_err(|_| {
                    ApiError::new(
                        ErrorCode::InvalidRequest,
                        format!("image id {} is not one the desktop issued", image.id),
                    )
                })
            });
            Some(ids.collect::<Result<_, _>>()?)
        };
        let body = SendTaskMessageRequest {
            execution_location: message
                .execution_location
                .map(|location| location.to_string()),
            prompt: prompt.clone(),
            mode: TaskMessageMode::Auto,
            executor_profile_id: Some(
                serde_json::to_value(profile).expect("profile selections always serialize"),
            ),
            image_ids,
            use_worktree: Some(message.use_worktree),
            target_branch: message.target_branch.clone(),
            selected_skill_ids: skills.into_iter().map(|(id, _)| id).collect(),
            context_refs: message.references.iter().filter_map(context_ref).collect(),
        };
        Ok(Payload { prompt, body })
    }

    /// `POST /rpc/tasks/:id/messages` starts the next turn;
    /// `POST /rpc/tasks/:id/queue` puts the message behind the running one.
    pub async fn deliver(
        &self,
        session_id: &str,
        payload: &Payload,
        delivery: Delivery,
    ) -> Result<(), ApiError> {
        let route = match delivery {
            Delivery::Send => &routes::TASK_MESSAGES,
            Delivery::Queue => &routes::TASK_QUEUE_ADD,
        };
        let _: Value = self
            .client
            .json(RawRequest::route(route, &[session_id]).body(&payload.body))
            .await?;
        Ok(())
    }

    /// What an existing session's composer starts from: the session's
    /// project, and the runtime its newest run used (none before a run).
    pub async fn session_composer(&self, session_id: &str) -> Result<SessionComposer, ApiError> {
        #[derive(Deserialize)]
        struct Run {
            #[serde(default)]
            executor_label: Option<String>,
            #[serde(default)]
            created_at: Option<String>,
        }
        #[derive(Deserialize)]
        struct Runs {
            runs: Vec<Run>,
        }
        let view = self.client.route(&SESSION, &[session_id], &[], None);
        let runs = self
            .client
            .json::<Runs>(RawRequest::route(&routes::TASK_RUNS, &[session_id]));
        let (view, runs): (Result<SessionView, ApiError>, _) = futures::join!(view, runs);
        let view = view?;
        let mut runs = runs?.runs;
        // RFC 3339 times of one server compare in order as text.
        runs.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let has_run = !runs.is_empty();
        let models = if has_run {
            self.cached_models()
        } else {
            Vec::new()
        };
        Ok(SessionComposer {
            project_id: view.project.id.to_string(),
            runtime: runs
                .last()
                .and_then(|run| run.executor_label.as_deref())
                .and_then(|label| runtime_of_label(label, &models)),
            has_run,
        })
    }
}

/// What an existing session's composer starts from.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionComposer {
    pub project_id: String,
    /// The runtime of the newest run; None before the first run.
    pub runtime: Option<RuntimeChoice>,
    /// A run has started: the session keeps its runtime.
    pub has_run: bool,
}

/// A run's `executor_label` (`{"executor", "model", "reasoning_effort"}`) as
/// the composer shows it: the model by its label.
pub fn runtime_of_label(label: &str, models: &[ModelOption]) -> Option<RuntimeChoice> {
    let value: Value = serde_json::from_str(label).ok()?;
    let agent = AgentKind(value.get("executor")?.as_str()?.to_owned());
    let model = value.get("model").and_then(Value::as_str).map(|wire| {
        models
            .iter()
            .find(|m| m.agent == agent && m.value == wire)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| wire.to_owned())
    });
    Some(RuntimeChoice {
        effort: value
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .and_then(Effort::parse),
        speed: (value.get("speed").and_then(Value::as_str) == Some("fast")).then_some(Speed::Fast),
        agent,
        model,
    })
}

/// Which executor changes a session's composer may still make.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutorLocks {
    /// A session that has run keeps its runtime: other runtimes' models are offered disabled.
    pub runtime_locked: bool,
    /// While a turn runs its model cannot change.
    pub model_locked: bool,
}

impl ExecutorLocks {
    pub fn new(has_run: bool, is_running: bool) -> Self {
        Self {
            runtime_locked: has_run || is_running,
            model_locked: is_running,
        }
    }

    /// The model pill is disabled when nothing in it can change.
    pub fn picker_disabled(self) -> bool {
        self.runtime_locked && self.model_locked
    }
}

/// The hint of a model row that belongs to another runtime.
pub const OTHER_RUNTIME_HINT: &str = "Start a new session to switch runtime";

/// An image the desktop holds: its id goes with the message, its path into the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadedImage {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// One message as a composer sends it (single-agent-session.tsx
/// buildPromptPayload; task_runs.rs `SendTaskMessageRequest`).
#[derive(Clone, Debug, PartialEq)]
pub struct ComposedMessage {
    pub text: String,
    pub references: Vec<ComposerReference>,
    pub images: Vec<UploadedImage>,
    pub runtime: RuntimeChoice,
    pub use_worktree: bool,
    pub target_branch: Option<String>,
    /// Where a new session runs; absent once it has started (it cannot change).
    pub execution_location: Option<ExecutionLocation>,
}

impl ComposedMessage {
    /// The prompt as shown until the desktop answers: each skill named by its name.
    pub fn preview(&self) -> String {
        let skills: Vec<(String, String)> = self
            .skill_names()
            .map(|name| (name.to_owned(), name.to_owned()))
            .collect();
        build_prompt(self.text.trim(), &self.references, &skills, &self.images)
    }

    fn skill_names(&self) -> impl Iterator<Item = &str> {
        self.references
            .iter()
            .filter(|r| r.kind == ReferenceKind::Skill)
            .map(|r| r.target.as_str())
    }
}

/// Whether a message starts the next turn or waits behind the running one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Send,
    Queue,
}

/// A message's prompt (skills resolved) and its request body.
#[derive(Clone, Debug, PartialEq)]
pub struct Payload {
    pub prompt: String,
    pub body: SendTaskMessageRequest,
}

/// buildPromptPayload of single-agent-session.tsx: `<context>`,
/// `<skills_context>`, one `![name](path)` per image, then the text, joined
/// by newlines (the shared `domain_rules::prompt_markup` writer).
pub fn build_prompt(
    text: &str,
    references: &[ComposerReference],
    skills: &[(String, String)],
    images: &[UploadedImage],
) -> String {
    let context: Vec<String> = references
        .iter()
        .filter_map(|reference| match reference.kind {
            ReferenceKind::File => Some(file_tag(&reference.target, true, None)),
            ReferenceKind::Directory => Some(file_tag(&reference.target, false, None)),
            ReferenceKind::Session => Some(session_tag(&reference.target, None)),
            ReferenceKind::Skill => None,
        })
        .collect();
    let skills: Vec<String> = skills
        .iter()
        .map(|(id, name)| skill_tag(id, name))
        .collect();
    let images: Vec<(&str, &str)> = images
        .iter()
        .map(|image| (image.name.as_str(), image.path.as_str()))
        .collect();
    compose_prompt(&context, &skills, &images, text)
}

/// contextEntriesToRefs of session/types/context.ts.
fn context_ref(reference: &ComposerReference) -> Option<ContextRefRequest> {
    let target = Some(reference.target.clone());
    let (kind, mode, task_id, path) = match reference.kind {
        ReferenceKind::File => ("file", "link", None, target),
        ReferenceKind::Directory => ("directory", "link", None, target),
        ReferenceKind::Session => ("session", "transcript", target, None),
        ReferenceKind::Skill => return None,
    };
    Some(ContextRefRequest {
        kind: kind.into(),
        task_id,
        target_task_id: None,
        session_id: None,
        target_session_id: None,
        path,
        branch: None,
        mode: Some(mode.into()),
        label: None,
        metadata: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ui_state::tests::{client, reply, router};
    use crate::services::ui_state::UiStateService;
    use mobile_link::client::testing::{default_answer, FakeDesk};
    use serde_json::json;

    #[test]
    fn identical_labels_match_only_the_selected_agent() {
        let mut models = static_models();
        let mut other = models[0].clone();
        other.agent = AgentKind("ANTIGRAVITY".into());
        other.value = "neon".into();
        let mut runtime = RuntimeChoice::new(other.agent.clone());
        runtime.pick(&other);
        assert_eq!(runtime.option(&models), None);
        models.push(other.clone());
        assert_eq!(runtime.option(&models), Some(&other));
    }

    #[test]
    fn picking_a_model_drops_the_settings_it_does_not_take() {
        let models = static_models();
        let mut runtime = RuntimeChoice::new(AgentKind::claude_code());
        assert_eq!(runtime.pill_label(), "Claude Code");
        assert_eq!(runtime.efforts(&models), Effort::LOW_TO_MAX);
        runtime.pick(&models[1]);
        runtime.effort = Some(Effort::Max);
        runtime.speed = Some(Speed::Fast);
        assert_eq!(runtime.pill_label(), "Opus");
        assert_eq!(runtime.pill_secondary().as_deref(), Some("Max · Fast"));
        runtime.speed = None;
        runtime.effort = None;
        for (label, name, effort) in [
            ("Gemini Carbon (High)", "Gemini Carbon", Some("High")),
            ("Gemini Neon (XHigh)", "Gemini Neon", Some("Extra High")),
            ("Sonnet (1M context)", "Sonnet (1M context)", None),
        ] {
            runtime.model = Some(label.into());
            assert_eq!(runtime.pill_label(), name);
            assert_eq!(runtime.pill_secondary().as_deref(), effort);
        }
        runtime.effort = Some(Effort::Max);
        let astra = models.iter().find(|m| m.value == "gpt-6.3-astra").unwrap();
        runtime.pick(astra);
        assert_eq!(runtime.agent.raw(), "CODEX");
        assert_eq!(runtime.effort, Some(Effort::Max));
        assert_eq!(runtime.speed, None);
        runtime.effort = Some(Effort::Persistent);
        assert_eq!(runtime.pill_secondary().as_deref(), Some("Persistent"));
        let sol = models.iter().find(|m| m.value == "gpt-6.2-sol").unwrap();
        runtime.pick(sol);
        assert_eq!(runtime.effort, None);
        runtime.effort = Some(Effort::Ultra);
        let luna = models.iter().find(|m| m.value == "gpt-6-luna").unwrap();
        runtime.pick(luna);
        assert_eq!(runtime.effort, None);
        assert!(models.iter().any(|m| m.value == "grok-4.7"));
        assert!(models
            .iter()
            .any(|m| m.agent.raw() == "GEMINI" && m.value == "pro"));
        runtime.switch_runtime(AgentKind("GROK".into()));
        assert_eq!(runtime, RuntimeChoice::new(AgentKind("GROK".into())));
        assert_eq!(runtime.efforts(&models).len(), 4);
        assert_eq!(ModelOption::search(&models, "gpt-6.3-astra").len(), 1);
        assert_eq!(AgentKind("NEW".into()).display_name(), "NEW");
    }

    #[test]
    fn the_base_branch_follows_the_checkout_until_one_is_picked() {
        let branches = vec![
            BranchOption {
                name: "main".into(),
                is_current: true,
            },
            BranchOption {
                name: "dev".into(),
                is_current: false,
            },
        ];
        assert_eq!(
            resolve_base_branch(None, &branches).as_deref(),
            Some("main")
        );
        assert_eq!(
            resolve_base_branch(Some("dev"), &branches).as_deref(),
            Some("dev")
        );
        assert_eq!(
            resolve_base_branch(Some("gone"), &branches).as_deref(),
            Some("main")
        );
        assert_eq!(
            resolve_base_branch(Some("gone"), &[]).as_deref(),
            Some("gone")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_profile_branches_skills_and_files_from_the_desktop() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/executor/profile")) => reply(r, 200, json!({"profile": {"executor": "CLAUDE_CODE", "model": "opus", "reasoning_effort": "high", "speed": "fast"}})),
            Some(("GET", "/rpc/executor/pi/models")) => reply(r, 200, json!([{"value": "k2", "label": "Kimi K2", "provider": "moonshot"}])),
            Some(("GET", "/rpc/executor/antigravity/models")) => reply(r, 500, json!({})),
            Some(("GET", "/rpc/projects/p1/git/branches")) => reply(r, 200, json!({"is_repository": true, "branches": [
                {"name": "dev", "is_current": false, "is_remote": false},
                {"name": "origin/main", "is_current": false, "is_remote": true},
                {"name": "main", "is_current": true, "is_remote": false},
            ]})),
            Some(("GET", "/rpc/projects")) => reply(r, 200, json!({"projects": [{"id": "p1", "name": "One", "git_repo_path": "/repo/one", "is_general": false}]})),
            Some(("GET", "/rpc/skills")) => {
                assert_eq!(r.params["query"]["workspace_path"], "/repo/one");
                reply(r, 200, json!({"skills": [{"id": "s", "name": "chro", "description": "Drive chro", "source": "user_claude"}]}))
            }
            Some(("GET", "/rpc/projects/p1/search")) => reply(r, 200, json!({"results": [
                {"path": "src", "is_file": false}, {"path": "src/a.rs", "is_file": true},
            ]})),
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects = ProjectsService::new(client.clone(), UiStateService::new(client.clone()));
        let composer = ComposerService::new(client, projects);
        let runtime = composer.default_runtime().await.unwrap();
        assert_eq!(runtime.model.as_deref(), Some("Opus"));
        assert_eq!(runtime.effort, Some(Effort::High));
        assert_eq!(runtime.speed, Some(Speed::Fast));
        let models = composer.models().await;
        assert_eq!(models.len(), static_models().len() + 1);
        assert_eq!(models.last().unwrap().description, "moonshot");
        let branches = composer.branches("p1").await.unwrap();
        assert_eq!(
            branches
                .branches
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            ["main", "dev"]
        );
        let skills = composer.skills("p1").await.unwrap();
        assert_eq!(skills[0].source, "~/.claude");
        assert_eq!(composer.files("p1", "").await.unwrap(), ["src/a.rs"]);
        let search = desk
            .received("request")
            .into_iter()
            .rfind(|r| r.params["path"] == "/rpc/projects/p1/search")
            .unwrap();
        assert_eq!(search.params["query"]["files_only"], "true");
        assert_eq!(search.params["query"]["limit"], "5");
    }

    #[tokio::test(start_paused = true)]
    async fn uses_the_desktops_fetched_catalogs_and_resolves_dynamic_default_labels() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/executor/profile")) => reply(
                r,
                200,
                json!({"profile": {"executor": "CODEX", "model": "gpt-6.4-sol", "reasoning_effort": "persistent"}}),
            ),
            Some(("GET", "/rpc/executor/models")) => reply(
                r,
                200,
                json!([
                    {
                        "value": "gpt-6.4-sol",
                        "label": "GPT-6.4-Sol",
                        "executor": "CODEX",
                        "description": "Future Codex model.",
                        "effort_levels": ["low", "medium", "high", "persistent"]
                    }
                ]),
            ),
            Some(("GET", "/rpc/executor/pi/models")) => reply(r, 200, json!([])),
            Some(("GET", "/rpc/executor/antigravity/models")) => reply(
                r,
                200,
                json!([{"value": "gemini-4-carbon-high", "label": "Gemini 4 Carbon (High)"}]),
            ),
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects = ProjectsService::new(client.clone(), UiStateService::new(client.clone()));
        let composer = ComposerService::new(client, projects);
        let runtime = composer.default_runtime().await.unwrap();
        assert_eq!(runtime.agent.raw(), "CODEX");
        assert_eq!(runtime.model.as_deref(), Some("gpt-6.4-sol"));
        assert!(desk
            .received("request")
            .iter()
            .all(|r| !r.params["path"].as_str().unwrap().ends_with("/models")));
        let other = composer.clone();
        futures::join!(composer.models(), other.models());
        let runtime = composer.default_runtime().await.unwrap();
        assert_eq!(runtime.model.as_deref(), Some("GPT-6.4-Sol"));
        assert_eq!(runtime.effort, Some(Effort::Persistent));

        let models = composer.models().await;
        let codex: Vec<_> = models.iter().filter(|m| m.agent.raw() == "CODEX").collect();
        assert_eq!(codex.len(), 1);
        assert_eq!(codex[0].value, "gpt-6.4-sol");
        assert!(codex[0].efforts.contains(&Effort::Persistent));
        assert!(models
            .iter()
            .any(|m| m.agent.raw() == "ANTIGRAVITY" && m.value == "gemini-4-carbon-high"));

        let profile = composer.executor_profile(&runtime).await;
        for agent in ["antigravity", "pi"] {
            let path = format!("/rpc/executor/{agent}/models");
            assert_eq!(
                desk.received("request")
                    .iter()
                    .filter(|r| r.params["path"] == path)
                    .count(),
                1
            );
        }
        assert_eq!(profile.model.as_deref(), Some("gpt-6.4-sol"));
        assert_eq!(profile.reasoning_effort, Some(ReasoningEffort::Persistent));
    }

    #[tokio::test(start_paused = true)]
    async fn uploads_a_photo_and_sends_a_turn_with_it_and_the_runtime() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("POST", "/rpc/images/upload")) => {
                assert_eq!(r.params["uploadedBytes"], 3);
                reply(r, 200, json!({"image": {"id": "6f1e0c4a-0000-4000-8000-000000000001", "file_path": ".chro/images/a.png", "original_name": "photo-1.png"}}))
            }
            Some(("GET", "/rpc/projects")) => reply(r, 200, json!({"projects": [{"id": "p1", "name": "One", "git_repo_path": "/repo/one", "is_general": false}]})),
            Some(("GET", "/rpc/skills")) => reply(r, 200, json!({"skills": [{"id": "sk-1", "name": "chro"}]})),
            Some(("POST", "/rpc/tasks/s1/messages")) => reply(r, 200, json!({"execution_id": "e"})),
            Some(("POST", "/rpc/tasks/s1/queue")) => reply(r, 200, json!({"queued": true, "position": 1})),
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects = ProjectsService::new(client.clone(), UiStateService::new(client.clone()));
        let composer = ComposerService::new(client, projects);
        let image = composer
            .upload_image("photo-1.png", "image/png", vec![1, 2, 3])
            .await
            .unwrap();
        assert_eq!(
            image,
            UploadedImage {
                id: "6f1e0c4a-0000-4000-8000-000000000001".into(),
                name: "photo-1.png".into(),
                path: ".chro/images/a.png".into()
            }
        );
        let mut runtime = RuntimeChoice::new(AgentKind::claude_code());
        runtime.pick(&static_models()[1]);
        let message = ComposedMessage {
            text: " Look at this \n".into(),
            references: vec![
                ComposerReference {
                    kind: ReferenceKind::Skill,
                    label: "#chro".into(),
                    target: "chro".into(),
                },
                ComposerReference {
                    kind: ReferenceKind::File,
                    label: "@a.rs".into(),
                    target: "src/a.rs".into(),
                },
            ],
            images: vec![image],
            runtime,
            use_worktree: true,
            target_branch: Some("main".into()),
            execution_location: None,
        };
        assert_eq!(
            message.preview(),
            "<context>\n<file path=\"src/a.rs\" />\n</context>\n<skills_context>\n<skill id=\"chro\" name=\"chro\" />\n</skills_context>\n![photo-1.png](.chro/images/a.png)\nLook at this"
        );
        let payload = composer.payload("p1", &message).await.unwrap();
        assert_eq!(
            payload.prompt,
            message.preview().replace("id=\"chro\"", "id=\"sk-1\"")
        );
        composer
            .deliver("s1", &payload, Delivery::Send)
            .await
            .unwrap();
        composer
            .deliver("s1", &payload, Delivery::Queue)
            .await
            .unwrap();
        let body = |path: &str| {
            desk.received("request")
                .into_iter()
                .find(|r| r.params["path"] == path)
                .unwrap()
                .params["body"]
                .clone()
        };
        let sent = body("/rpc/tasks/s1/messages");
        assert_eq!(sent, body("/rpc/tasks/s1/queue"));
        assert_eq!(
            sent,
            json!({
                "prompt": payload.prompt, "mode": "auto",
                "executor_profile_id": {"executor": "CLAUDE_CODE", "model": "opus"},
                "image_ids": ["6f1e0c4a-0000-4000-8000-000000000001"], "use_worktree": true, "target_branch": "main",
                "selected_skill_ids": ["sk-1"],
                "context_refs": [{"kind": "file", "task_id": null, "target_task_id": null, "session_id": null, "target_session_id": null, "path": "src/a.rs", "branch": null, "mode": "link", "label": null, "metadata": null}]
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_composer_starts_from_the_newest_run() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/v1/sessions/s1")) => vec![mobile_link::client::testing::ok(
                &r.id,
                json!({"status": 200, "body": {"ok": true, "result": {
                    "id": "11111111-1111-1111-1111-111111111111", "slug": null, "title": "t",
                    "project": {"id": "22222222-2222-2222-2222-222222222222", "slug": null, "name": "p", "path": "/p"},
                    "state": "idle", "status": "completed", "agent": "CODEX", "branch": null, "worktree": null,
                    "note": null, "summary": null, "turn": null, "queue": [], "parent": null, "children": [],
                    "created_at": "2026-12-04T10:00:00Z", "updated_at": "2026-12-04T10:00:00Z"
                }, "meta": {"runtime_id": "r", "contract_rev": "x"}}}),
            )],
            Some(("GET", "/rpc/tasks/s1/runs")) => reply(r, 200, json!({"runs": [
                {"id": "r2", "created_at": "2026-12-04T11:00:00Z", "executor_label": "{\"executor\":\"CODEX\",\"model\":\"gpt-6-luna\",\"reasoning_effort\":\"high\"}"},
                {"id": "r1", "created_at": "2026-12-04T10:00:00Z", "executor_label": "{\"executor\":\"CLAUDE_CODE\"}"},
            ]})),
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects = ProjectsService::new(client.clone(), UiStateService::new(client.clone()));
        let composer = ComposerService::new(client, projects);
        let seed = composer.session_composer("s1").await.unwrap();
        assert_eq!(seed.project_id, "22222222-2222-2222-2222-222222222222");
        assert!(seed.has_run);
        let runtime = seed.runtime.unwrap();
        assert_eq!(runtime.agent.raw(), "CODEX");
        let luna = static_models()
            .into_iter()
            .find(|m| m.value == "gpt-6-luna")
            .unwrap();
        assert_eq!(runtime.model, Some(luna.label));
        assert_eq!(runtime.effort, Some(Effort::High));
    }

    #[test]
    fn a_session_that_has_run_keeps_its_runtime_and_a_running_one_its_model() {
        assert!(!ExecutorLocks::new(false, false).runtime_locked);
        let ran = ExecutorLocks::new(true, false);
        assert!(ran.runtime_locked && !ran.picker_disabled());
        assert!(ExecutorLocks::new(true, true).picker_disabled());
        assert_eq!(
            runtime_of_label("{\"executor\":\"GROK\",\"speed\":\"fast\"}", &[]),
            Some(RuntimeChoice {
                speed: Some(Speed::Fast),
                ..RuntimeChoice::new(AgentKind("GROK".into()))
            })
        );
        assert_eq!(runtime_of_label("not json", &[]), None);
    }
}

#[cfg(test)]
mod location_tests {
    use super::*;
    use crate::services::ui_state::tests::{client, reply, router};
    use crate::services::ui_state::UiStateService;
    use mobile_link::client::testing::{default_answer, FakeDesk};
    use serde_json::json;

    const HOST: &str = "33333333-3333-4333-8333-333333333333";

    fn hosts() -> Value {
        json!([
            {"id": HOST, "name":"dev-ubuntu", "protocol":"ssh", "base_url":"dev", "enabled":true, "status":"connected"},
            {"id":"44444444-4444-4444-8444-444444444444","name":"build-box","base_url":"build","enabled":true,"status":"offline"},
            {"id":"55555555-5555-4555-8555-555555555555","name":"hidden","base_url":"hidden","enabled":false,"status":"connected"}
        ])
    }

    #[tokio::test(start_paused = true)]
    async fn work_in_lists_enabled_hosts_and_only_allows_connected_ones() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/remote-hosts")) => reply(r, 200, hosts()),
            Some(("GET", "/rpc/cloud/sessions/s1")) => {
                reply(r, 200, json!({"location": format!("host:{HOST}")}))
            }
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let projects = ProjectsService::new(client.clone(), UiStateService::new(client.clone()));
        let composer = ComposerService::new(client, projects);
        let hosts = composer.remote_hosts().await.unwrap();
        let agent = AgentKind::claude_code();
        let rows = location_options(true, &agent, &hosts);
        assert_eq!(
            rows.iter()
                .map(|r| (r.name.as_str(), r.enabled))
                .collect::<Vec<_>>(),
            [
                ("This Mac", true),
                ("Cloud", true),
                ("dev-ubuntu", true),
                ("build-box", false)
            ]
        );
        assert_eq!(
            rows[2].location,
            ExecutionLocation::RemoteHost(HOST.parse().unwrap())
        );
        assert_eq!(
            composer.session_location("s1").await.unwrap().as_deref(),
            Some("dev-ubuntu")
        );
        assert_eq!(location_options(false, &agent, &hosts)[1], rows[2]);
        assert_eq!(location_options(false, &agent, &[]).len(), 1);
    }

    #[test]
    fn local_agents_see_cloud_but_cannot_select_it() {
        for agent in AgentKind::all() {
            let rows = location_options(true, &agent, &[]);
            assert_eq!(rows[1].location, ExecutionLocation::Cloud);
            assert_eq!(
                rows[1].enabled,
                matches!(agent.raw(), "CLAUDE_CODE" | "CODEX" | "PI")
            );
        }
    }
}
