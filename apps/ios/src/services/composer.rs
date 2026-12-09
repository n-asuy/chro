//! What a composer needs besides the sessions themselves: the agents and the
//! model catalogue, the default runtime, the branches for "From", the
//! context sources of the + sheet (skills, files), the photos it uploads, and
//! the message it sends (SwiftUI app: ChroServices/SessionsLiveService.swift
//! "Composer payload" and ConversationLiveService.swift `send`/`enqueue`).
use super::projects::ProjectsService;
use super::sessions::{ComposerReference, ExecutionLocation, ReferenceKind};
use super::{decode_json, Client};
use crate::api::ApiError;
use mobile_link::client::{HttpMethod, RawRequest};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use server_contract::operator::api::SessionView;
use server_contract::operator::routes::SESSION;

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

/// Reasoning effort; the wire name of Extra High is `xhigh`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
}

impl Effort {
    pub const LOW_TO_MAX: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    pub fn low_to_ultra() -> Vec<Self> {
        let mut all = Self::LOW_TO_MAX.to_vec();
        all.push(Self::Ultra);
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
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::low_to_ultra().into_iter().find(|e| e.raw() == raw)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::XHigh => "Extra High",
            Self::Max => "Max",
            Self::Ultra => "Ultra",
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

/// The Claude and Codex presets of lib/agent-runtime-options.ts (the desktop
/// keeps them in code); pi's and Antigravity's models come from the desktop.
pub fn static_models() -> Vec<ModelOption> {
    let model = |label: &str,
                 value: &str,
                 agent: &str,
                 description: &str,
                 efforts: Vec<Effort>,
                 fast: bool| ModelOption {
        label: label.into(),
        value: value.into(),
        agent: AgentKind(agent.into()),
        description: description.into(),
        efforts,
        supports_fast_speed: fast,
    };
    let max = || Effort::LOW_TO_MAX.to_vec();
    let ultra = Effort::low_to_ultra;
    vec![
        model(
            "Fable 5.2",
            "fable",
            "CLAUDE_CODE",
            "Most capable model for demanding, long-horizon work.",
            max(),
            true,
        ),
        model(
            "Opus 5.5",
            "opus",
            "CLAUDE_CODE",
            "Highly capable model for complex agentic coding.",
            max(),
            true,
        ),
        model(
            "Sonnet 5.5",
            "sonnet",
            "CLAUDE_CODE",
            "Balanced model for everyday coding.",
            max(),
            false,
        ),
        model(
            "Haiku 5.5",
            "haiku",
            "CLAUDE_CODE",
            "Fastest, most cost-efficient model.",
            max(),
            false,
        ),
        model(
            "GPT-6.1 Sol",
            "gpt-6.1-sol",
            "CODEX",
            "Latest workhorse model for coding and everyday work.",
            ultra(),
            false,
        ),
        model(
            "GPT-6 Astra",
            "gpt-6-astra",
            "CODEX",
            "Frontier intelligence for the most demanding work.",
            ultra(),
            false,
        ),
        model(
            "GPT-6.1 Terra",
            "gpt-6.1-terra",
            "CODEX",
            "Balanced model for straightforward work.",
            ultra(),
            false,
        ),
        model(
            "GPT-6 Sol",
            "gpt-6-sol",
            "CODEX",
            "Previous generation workhorse model.",
            ultra(),
            false,
        ),
        model(
            "GPT-6 Luna",
            "gpt-6-luna",
            "CODEX",
            "Fast and affordable model for easier tasks.",
            max(),
            false,
        ),
        model(
            "GPT-5.6 Sol",
            "gpt-5.6-sol",
            "CODEX",
            "Older generation workhorse model.",
            ultra(),
            false,
        ),
        model(
            "GPT-5.6 Terra",
            "gpt-5.6-terra",
            "CODEX",
            "Older balanced model for straightforward work.",
            ultra(),
            false,
        ),
        model(
            "GPT-5.6 Luna",
            "gpt-5.6-luna",
            "CODEX",
            "Older fast and efficient model.",
            max(),
            false,
        ),
    ]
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

    fn option<'a>(&self, models: &'a [ModelOption]) -> Option<&'a ModelOption> {
        models
            .iter()
            .find(|m| Some(&m.label) == self.model.as_ref())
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

    /// The composer pill: the model label, or the runtime's name for its default.
    pub fn pill_label(&self) -> String {
        self.model
            .clone()
            .unwrap_or_else(|| self.agent.display_name())
    }

    pub fn pill_secondary(&self) -> Option<String> {
        let parts: Vec<&str> = [
            self.effort.map(Effort::label),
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
    client: Client,
    projects: ProjectsService,
}

impl ComposerService {
    pub fn new(client: Client, projects: ProjectsService) -> Self {
        Self { client, projects }
    }

    /// The presets and the models pi and Antigravity report.
    pub async fn models(&self) -> Vec<ModelOption> {
        #[derive(Deserialize)]
        struct Listed {
            value: String,
            label: String,
            #[serde(default)]
            provider: Option<String>,
        }
        let pi: Vec<Listed> = self
            .client
            .json(RawRequest::get("/rpc/executor/pi/models"))
            .await
            .unwrap_or_default();
        let antigravity: Vec<Listed> = self
            .client
            .json(RawRequest::get("/rpc/executor/antigravity/models"))
            .await
            .unwrap_or_default();
        let listed = |agent: &str, model: Listed, description: String| ModelOption {
            label: model.label,
            value: model.value,
            agent: AgentKind(agent.into()),
            description,
            efforts: Vec::new(),
            supports_fast_speed: false,
        };
        let mut models = static_models();
        models.extend(pi.into_iter().map(|m| {
            let provider = m.provider.clone().unwrap_or_default();
            listed("PI", m, provider)
        }));
        models.extend(
            antigravity
                .into_iter()
                .map(|m| listed("ANTIGRAVITY", m, String::new())),
        );
        models
    }

    pub async fn profile(&self) -> Result<ExecutorProfileRow, ApiError> {
        let envelope: ProfileEnvelope = self
            .client
            .json(RawRequest::get("/rpc/executor/profile"))
            .await?;
        Ok(envelope.profile)
    }

    /// Settings → default agent, the model shown by its label.
    pub async fn default_runtime(&self) -> Result<RuntimeChoice, ApiError> {
        let profile = self.profile().await?;
        let agent = AgentKind(profile.executor);
        let model = profile.model.map(|value| {
            static_models()
                .into_iter()
                .find(|m| m.agent == agent && m.value == value)
                .map(|m| m.label)
                .unwrap_or(value)
        });
        Ok(RuntimeChoice {
            agent,
            model,
            effort: profile.reasoning_effort.as_deref().and_then(Effort::parse),
            speed: (profile.speed.as_deref() == Some("fast")).then_some(Speed::Fast),
        })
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
        let path = RawRequest::path(&["rpc", "projects", project_id, "git", "branches"]);
        let list: List = self.client.json(RawRequest::get(path)).await?;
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
            .json(RawRequest::get("/rpc/skills").query("workspace_path", project.git_repo_path))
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
            RawRequest::get(RawRequest::path(&["rpc", "projects", project_id, "search"]))
                .query("q", needle);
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
    pub async fn executor_profile(&self, runtime: &RuntimeChoice) -> Value {
        let mut profile = Map::new();
        profile.insert("executor".into(), runtime.agent.raw().into());
        if let Some(label) = &runtime.model {
            let catalogue = self.models().await;
            let value = catalogue
                .iter()
                .find(|m| &m.label == label && m.agent == runtime.agent)
                .map(|m| m.value.clone())
                .unwrap_or_else(|| label.clone());
            profile.insert("model".into(), value.into());
        }
        if let Some(effort) = runtime.effort {
            profile.insert("reasoning_effort".into(), effort.raw().into());
        }
        if runtime.speed == Some(Speed::Fast) {
            profile.insert("speed".into(), "fast".into());
        }
        Value::Object(profile)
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
            .upload(UPLOAD_PATH, name, content_type, data)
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
        let mut body = Map::new();
        body.insert("prompt".into(), prompt.clone().into());
        body.insert("mode".into(), "auto".into());
        body.insert(
            "executor_profile_id".into(),
            self.executor_profile(&message.runtime).await,
        );
        if !message.images.is_empty() {
            body.insert(
                "image_ids".into(),
                message
                    .images
                    .iter()
                    .map(|i| Value::from(i.id.as_str()))
                    .collect(),
            );
        }
        body.insert("use_worktree".into(), message.use_worktree.into());
        if let Some(location) = message.execution_location {
            body.insert("execution_location".into(), location.raw().into());
        }
        if let Some(branch) = &message.target_branch {
            body.insert("target_branch".into(), branch.clone().into());
        }
        body.insert(
            "selected_skill_ids".into(),
            skills
                .iter()
                .map(|(id, _)| Value::from(id.as_str()))
                .collect(),
        );
        body.insert(
            "context_refs".into(),
            message.references.iter().filter_map(context_ref).collect(),
        );
        Ok(Payload {
            prompt,
            body: Value::Object(body),
        })
    }

    /// `POST /rpc/tasks/:id/messages` starts the next turn;
    /// `POST /rpc/tasks/:id/queue` puts the message behind the running one.
    pub async fn deliver(
        &self,
        session_id: &str,
        payload: &Payload,
        delivery: Delivery,
    ) -> Result<(), ApiError> {
        let last = match delivery {
            Delivery::Send => "messages",
            Delivery::Queue => "queue",
        };
        let path = RawRequest::path(&["rpc", "tasks", session_id, last]);
        let _: Value = self
            .client
            .json(RawRequest::new(HttpMethod::Post, path).body(payload.body.clone()))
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
        let runs_path = RawRequest::path(&["rpc", "tasks", session_id, "runs"]);
        let runs = self.client.json::<Runs>(RawRequest::get(runs_path));
        let (view, runs): (Result<SessionView, ApiError>, _) = futures::join!(view, runs);
        let view = view?;
        let mut runs = runs?.runs;
        // RFC 3339 times of one server compare in order as text.
        runs.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let has_run = !runs.is_empty();
        let models = if has_run {
            self.models().await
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

const UPLOAD_PATH: &str = "/rpc/images/upload";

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

/// Which executor changes a session's composer may still make
/// (SessionComposerRules.swift `ExecutorLocks`).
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
    pub body: Value,
}

/// buildPromptPayload of single-agent-session.tsx: `<context>`,
/// `<skills_context>`, one `![name](path)` per image, then the text, joined
/// by newlines.
pub fn build_prompt(
    text: &str,
    references: &[ComposerReference],
    skills: &[(String, String)],
    images: &[UploadedImage],
) -> String {
    let mut parts = Vec::new();
    let context: Vec<String> = references
        .iter()
        .filter_map(|reference| match reference.kind {
            ReferenceKind::File => Some(format!("<file path=\"{}\" />", xml_attribute(&reference.target))),
            ReferenceKind::Directory => Some(format!("<directory path=\"{}\" />", xml_attribute(&reference.target))),
            ReferenceKind::Session => Some(format!(
                "<past_session task_id=\"{}\">\nReferenced session. A summary is injected at execution time; run `chro session read {} --format markdown` for the full transcript.\n</past_session>",
                xml_attribute(&reference.target),
                reference.target
            )),
            ReferenceKind::Skill => None,
        })
        .collect();
    if !context.is_empty() {
        parts.push(format!("<context>\n{}\n</context>", context.join("\n")));
    }
    if !skills.is_empty() {
        let tags: Vec<String> = skills
            .iter()
            .map(|(id, name)| {
                format!(
                    "<skill id=\"{}\" name=\"{}\" />",
                    xml_attribute(id),
                    xml_attribute(name)
                )
            })
            .collect();
        parts.push(format!(
            "<skills_context>\n{}\n</skills_context>",
            tags.join("\n")
        ));
    }
    if !images.is_empty() {
        let images: Vec<String> = images
            .iter()
            .map(|i| format!("![{}]({})", i.name, i.path))
            .collect();
        parts.push(images.join("\n"));
    }
    if !text.is_empty() {
        parts.push(text.to_owned());
    }
    parts.join("\n").trim().to_owned()
}

fn xml_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// contextEntriesToRefs of session/types/context.ts.
fn context_ref(reference: &ComposerReference) -> Option<Value> {
    match reference.kind {
        ReferenceKind::File => {
            Some(json!({"kind": "file", "path": reference.target, "mode": "link"}))
        }
        ReferenceKind::Directory => {
            Some(json!({"kind": "directory", "path": reference.target, "mode": "link"}))
        }
        ReferenceKind::Session => {
            Some(json!({"kind": "session", "task_id": reference.target, "mode": "transcript"}))
        }
        ReferenceKind::Skill => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ui_state::tests::{client, reply, router};
    use crate::services::ui_state::UiStateService;
    use mobile_link::client::testing::{default_answer, FakeDesk};
    use serde_json::json;

    #[test]
    fn picking_a_model_drops_the_settings_it_does_not_take() {
        let models = static_models();
        let mut runtime = RuntimeChoice::new(AgentKind::claude_code());
        assert_eq!(runtime.pill_label(), "Claude Code");
        assert_eq!(runtime.efforts(&models), Effort::LOW_TO_MAX);
        runtime.pick(&models[1]);
        runtime.effort = Some(Effort::Max);
        runtime.speed = Some(Speed::Fast);
        assert_eq!(runtime.pill_label(), "Opus 5.5");
        assert_eq!(runtime.pill_secondary().as_deref(), Some("Max · Fast"));
        let luna = models.iter().find(|m| m.value == "gpt-6-luna").unwrap();
        runtime.pick(luna);
        assert_eq!(runtime.agent.raw(), "CODEX");
        assert_eq!(runtime.effort, Some(Effort::Max));
        assert_eq!(runtime.speed, None);
        let sol = models.iter().find(|m| m.value == "gpt-6-sol").unwrap();
        runtime.effort = Some(Effort::Ultra);
        runtime.pick(luna);
        assert_eq!(runtime.effort, None);
        let _ = sol;
        runtime.switch_runtime(AgentKind("GROK".into()));
        assert_eq!(runtime, RuntimeChoice::new(AgentKind("GROK".into())));
        assert_eq!(runtime.efforts(&models).len(), 4);
        assert_eq!(ModelOption::search(&models, "balanced").len(), 3);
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
        assert_eq!(runtime.model.as_deref(), Some("Opus 5.5"));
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
    async fn uploads_a_photo_and_sends_a_turn_with_it_and_the_runtime() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("POST", "/rpc/images/upload")) => {
                assert_eq!(r.params["uploadedBytes"], 3);
                reply(r, 200, json!({"image": {"id": "img-1", "file_path": ".chro/images/a.png", "original_name": "photo-1.png"}}))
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
                id: "img-1".into(),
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
                "image_ids": ["img-1"], "use_worktree": true, "target_branch": "main",
                "selected_skill_ids": ["sk-1"],
                "context_refs": [{"kind": "file", "path": "src/a.rs", "mode": "link"}]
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
