//! The sessions of the active desktop: the list feed (the host's window of
//! live sessions, `/streams/session-list`, or every task, `/streams/tasks`, on
//! a host without it), the archive, search, and starting, continuing,
//! archiving and deleting sessions.
use super::composer::{
    AgentKind, ComposedMessage, ComposerService, Delivery, RuntimeChoice, UploadedImage,
};
use super::projects::ProjectsService;
use super::ui_state::{SessionSortMode, UiStateService};
use super::{decode_json, run_on, stream_frame, Client};
use crate::api::{ApiCode, ApiError};
use backend_protocol::{PatchDocument, StreamFrame};
use chrono::{DateTime, Utc};
use futures::future::Either;
use mobile_link::client::{LinkError, RawRequest, StreamEvent};
use mobile_link::routes;
use serde::de::IntoDeserializer;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use server_contract::operator::api::{NewSession, UpdateSession};
use server_contract::operator::routes::{SESSION, SESSION_CREATE, SESSION_UPDATE};
use server_contract::operator::ErrorCode;
use server_contract::{
    ForkRequest, ForkWorkspace, SessionMergeState, TaskStatus, UpdateTaskStatusRequest,
};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// Where a session's latest pull request or merge stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MergeState {
    Open,
    Merged,
}

impl MergeState {
    fn from_wire(state: Option<SessionMergeState>) -> Option<Self> {
        match state {
            Some(SessionMergeState::Open) => Some(Self::Open),
            Some(SessionMergeState::Merged) => Some(Self::Merged),
            Some(SessionMergeState::Unknown) | None => None,
        }
    }
}

/// The facts of one session (a task row on the server) that the list, the
/// palette and the project overview need.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionSummary {
    pub id: String,
    /// The short id the desktop shows in monospace (first 4 hex of the id).
    pub short_id: String,
    pub project_id: String,
    pub title: Option<String>,
    /// The latest turn's outcome: `pending`, `in_progress`, `completed`, `failed` or `cancelled`.
    pub status: String,
    /// A run is attached.
    pub is_running: bool,
    /// The agent is blocked on the user (an approval or a question).
    pub awaiting_input: bool,
    pub worktree_deleted: bool,
    pub delegated_from_id: Option<String>,
    pub forked_from_title: Option<String>,
    pub note: Option<String>,
    pub summary: Option<String>,
    pub agent: AgentKind,
    /// The raw executor wire name of the latest run (`None` before any turn ran).
    pub last_executor: Option<String>,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    /// A session icon name; None before one was chosen.
    pub icon: Option<String>,
    pub merge_state: Option<MergeState>,
    pub created_at: DateTime<Utc>,
    /// Also the read watermark: advances when a run completes.
    pub updated_at: DateTime<Utc>,
}

impl SessionSummary {
    /// The desktop's fallback for a session the agent has not titled yet.
    pub const UNTITLED: &'static str = "Unconfirmed Session";

    /// Lower tiers appear first. The same fields are matched on windowless hosts.
    pub(crate) fn search_rank(&self, needle: &regex::Regex, project: &str) -> Option<u8> {
        if let Some(hit) = self.title.as_deref().and_then(|t| needle.find(t)) {
            return Some(u8::from(hit.start() != 0));
        }
        if self.summary.as_deref().is_some_and(|s| needle.is_match(s))
            || self.note.as_deref().is_some_and(|s| needle.is_match(s))
        {
            return Some(2);
        }
        if self.branch.as_deref().is_some_and(|s| needle.is_match(s)) {
            return Some(3);
        }
        needle.is_match(project).then_some(4)
    }

    pub fn has_title(&self) -> bool {
        self.title.as_deref().is_some_and(|t| !t.is_empty())
    }

    pub fn display_title(&self) -> &str {
        match &self.title {
            Some(title) if !title.is_empty() => title,
            _ => Self::UNTITLED,
        }
    }
}

/// A literal search. Match offsets always refer to the original UTF-8 string.
pub(crate) fn search_pattern(query: &str) -> Option<regex::Regex> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    regex::RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()
        .ok()
}

pub fn short_id(id: &str) -> String {
    id.chars().filter(|c| *c != '-').take(4).collect()
}

/// The desktop's archive is `status == "cancelled"` (use-archived-sessions.ts).
pub const ARCHIVED_STATUS: &str = "cancelled";
/// The status a session restored from the archive starts over with.
pub const RESTORED_STATUS: &str = "pending";

/// One task as the streams and the `/rpc/tasks` writes send it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct TaskRow {
    id: String,
    project_id: String,
    #[serde(default)]
    title: String,
    status: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    worktree_deleted: Option<bool>,
    #[serde(default)]
    active_session_id: Option<String>,
    #[serde(default)]
    awaiting_input: Option<bool>,
    #[serde(default)]
    created_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    last_executor: Option<String>,
    #[serde(default)]
    last_summary: Option<String>,
    #[serde(default)]
    forked_from_title: Option<String>,
    #[serde(default)]
    delegated_from_id: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    merge_state: Option<SessionMergeState>,
}

impl TaskRow {
    fn decode(value: &Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    fn is_archived(&self) -> bool {
        self.status == ARCHIVED_STATUS
    }

    fn summary(&self, default_agent: &AgentKind) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            short_id: short_id(&self.id),
            project_id: self.project_id.clone(),
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            status: self.status.clone(),
            is_running: self.active_session_id.is_some(),
            awaiting_input: self.awaiting_input.unwrap_or(false),
            worktree_deleted: self.worktree_deleted.unwrap_or(false),
            delegated_from_id: self.delegated_from_id.clone(),
            forked_from_title: self.forked_from_title.clone(),
            note: self.note.clone(),
            summary: self.last_summary.clone(),
            agent: self
                .last_executor
                .clone()
                .map(AgentKind)
                .unwrap_or_else(|| default_agent.clone()),
            last_executor: self.last_executor.clone(),
            model: None,
            branch: self.branch.clone(),
            target_branch: None,
            icon: self.icon.clone(),
            merge_state: MergeState::from_wire(self.merge_state),
            created_at: self.created_at.unwrap_or(self.updated_at),
            updated_at: self.updated_at,
        }
    }
}

/// Live and archived sessions of one project on the host, held or not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionCounts {
    pub live: usize,
    pub archived: usize,
}

/// What the phone asks the host's session list stream to hold: per project
/// the first rows of the list's order, the projects extended with "Show
/// more", and the sessions it pinned or opened (crates/db `SessionWindow`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionListWindow {
    pub sort_mode: SessionSortMode,
    project_limits: HashMap<String, usize>,
    /// Sessions held regardless of their position, oldest first.
    held: Vec<String>,
}

impl SessionListWindow {
    /// Rows per project: Home's Recent shows 8, the list previews 5.
    pub const PER_PROJECT: usize = 10;
    /// Rows one "Show more" adds.
    pub const PAGE_SIZE: usize = 50;
    /// Most sessions one window names.
    pub const MAX_INCLUDED: usize = 500;

    pub fn limit(&self, project_id: &str) -> usize {
        self.project_limits
            .get(project_id)
            .copied()
            .unwrap_or(Self::PER_PROJECT)
    }

    /// The next page of `project_id`: where it starts and how many rows it asks for.
    pub fn next_page(&self, project_id: &str) -> (usize, usize) {
        (self.limit(project_id), Self::PAGE_SIZE)
    }

    pub fn extend(&mut self, project_id: &str, page: (usize, usize)) {
        let limit = self.limit(project_id).max(page.0 + page.1);
        self.project_limits.insert(project_id.to_owned(), limit);
    }

    pub fn hold(&mut self, session_id: &str) {
        if self.held.iter().any(|id| id == session_id) {
            return;
        }
        self.held.push(session_id.to_owned());
        if self.held.len() > Self::MAX_INCLUDED {
            let excess = self.held.len() - Self::MAX_INCLUDED;
            self.held.drain(..excess);
        }
    }

    /// The subscription's parameters; `pinned` sessions are always included.
    pub fn params(&self, pinned: &[String]) -> Map<String, Value> {
        let mut sorted_pins = pinned.to_vec();
        sorted_pins.sort();
        let mut include: Vec<&str> = Vec::new();
        for id in sorted_pins.iter().chain(self.held.iter().rev()) {
            if !include.contains(&id.as_str()) && include.len() < Self::MAX_INCLUDED {
                include.push(id);
            }
        }
        let mut params = Map::new();
        params.insert("sort".into(), self.sort_mode.as_str().into());
        params.insert("limit".into(), Self::PER_PROJECT.to_string().into());
        if !self.project_limits.is_empty() {
            let mut limits: Vec<_> = self.project_limits.iter().collect();
            limits.sort();
            let joined = limits
                .iter()
                .map(|(id, limit)| format!("{id}:{limit}"))
                .collect::<Vec<_>>()
                .join(",");
            params.insert("project_limits".into(), joined.into());
        }
        if !include.is_empty() {
            params.insert("include".into(), include.join(",").into());
        }
        params
    }
}

/// What the list screens read: the held sessions (non-archived, most recent
/// first) and the host's per-project counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionsSnapshot {
    pub sessions: Arc<Vec<SessionSummary>>,
    pub counts: Arc<HashMap<String, SessionCounts>>,
    /// The first snapshot of the list arrived.
    pub received: bool,
}

/// The task ids under `/tasks/<id>` a patch's operations touch; None when one
/// touches anything else (the whole collection, say). Operations on the counts
/// touch no task.
fn touched_task_ids(patch: &Value) -> Option<Vec<String>> {
    let mut ids = Vec::new();
    for operation in patch.as_array()? {
        let path = operation["path"].as_str()?;
        if path == "/counts" || path.starts_with("/counts/") {
            continue;
        }
        let id = path.strip_prefix("/tasks/")?.split('/').next()?;
        ids.push(id.replace("~1", "/").replace("~0", "~"));
    }
    Some(ids)
}

/// The list's document and the state of its subscription.
struct Feed {
    /// `{"tasks": {id: task}}`, plus `"counts"` on the windowed stream.
    document: PatchDocument,
    rows: HashMap<String, TaskRow>,
    ready: bool,
    windowed: bool,
    window: SessionListWindow,
    /// The sort the current subscription asked for; another one restarts it.
    subscribed_sort: Option<SessionSortMode>,
    /// Sessions already asked for by id: one the host did not send is archived or gone.
    asked: HashSet<String>,
    /// The latest search's rows, so opening a result holds it without asking again.
    searched: HashMap<String, Value>,
    /// The executor of `GET /rpc/executor/profile`, for sessions that never ran.
    profile: Option<RuntimeChoice>,
    profile_revision: u64,
    starting: HashMap<String, SessionSummary>,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            // The collection the snapshot's `replace /tasks` and any row
            // applied ahead of it land in.
            document: PatchDocument::with_root(json!({"tasks": {}})),
            rows: HashMap::new(),
            ready: false,
            windowed: false,
            window: SessionListWindow::default(),
            subscribed_sort: None,
            asked: HashSet::new(),
            searched: HashMap::new(),
            profile: None,
            profile_revision: 0,
            starting: HashMap::new(),
        }
    }
}

/// Aborts the feed when the last clone of the service goes.
struct FeedTask(Mutex<Option<tokio::task::AbortHandle>>);

impl Drop for FeedTask {
    fn drop(&mut self) {
        if let Some(handle) = self.0.lock().unwrap().take() {
            handle.abort();
        }
    }
}

/// The projects a lookup covers.
#[derive(Clone, Copy, Debug)]
pub enum ProjectScope<'a> {
    Every,
    /// Only these; none covers nothing.
    Only(&'a [String]),
}

impl ProjectScope<'_> {
    fn covers(self, project_id: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Only(ids) => ids.iter().any(|id| id == project_id),
        }
    }
}

/// A session in a project's Archive sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct ArchivedSession {
    pub session: SessionSummary,
    pub archived_at: DateTime<Utc>,
}

/// A page of a project's archive and how many archived sessions match in all.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ArchivedPage {
    pub sessions: Vec<ArchivedSession>,
    pub total: usize,
}

impl ArchivedPage {
    pub const SIZE: usize = 50;
}

/// What deleting a session removes beyond its conversation and logs.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SessionDeletePlan {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktrees: Vec<String>,
    #[serde(default)]
    pub uncommitted_files: Option<usize>,
}

/// Where a continued session works: the source's checkout or a new worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuationCheckout {
    SameCheckout,
    NewWorktree,
}

impl ContinuationCheckout {
    fn workspace(self) -> ForkWorkspace {
        match self {
            Self::SameCheckout => ForkWorkspace::Same,
            Self::NewWorktree => ForkWorkspace::NewWorktree,
        }
    }
}

/// A context reference the composer attaches to a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ReferenceKind {
    File,
    Directory,
    Skill,
    Session,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ComposerReference {
    pub kind: ReferenceKind,
    /// What the pill shows, e.g. `@stock.ts` or `#chro`.
    pub label: String,
    /// The path, skill name or session id the pill stands for.
    pub target: String,
}

impl ComposerReference {
    pub fn key(&self) -> String {
        format!("{:?}:{}", self.kind, self.target)
    }
}

pub use server_contract::ExecutionLocation;

/// `POST /v1/sessions` and its first turn, as the launcher's composer builds them.
#[derive(Clone, Debug, PartialEq)]
pub struct NewSessionRequest {
    pub project_id: String,
    pub prompt: String,
    pub runtime: RuntimeChoice,
    /// "From"; None in a scratch chat.
    pub base_branch: Option<String>,
    /// Always false in a scratch chat.
    pub use_worktree: bool,
    pub execution_location: ExecutionLocation,
    pub references: Vec<ComposerReference>,
    /// Photos already uploaded with `ComposerService::upload_image`.
    pub images: Vec<UploadedImage>,
}

/// Codes after which a change may or may not have taken effect.
pub fn is_outcome_unknown(error: &ApiError) -> bool {
    match &error.code {
        ApiCode::Known(code) => matches!(code, ErrorCode::Unreachable | ErrorCode::Timeout),
        ApiCode::Other(code) => code == "deadline_exceeded",
    }
}

pub const WINDOWED_STREAM: &str = "/streams/session-list";
pub const ALL_TASKS_STREAM: &str = "/streams/tasks";
/// Delay before subscribing again when the desktop ended the stream.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(2);
/// How long a call waits for the first list snapshot of a connection.
const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct SessionsService {
    client: Client,
    ui: UiStateService,
    projects: ProjectsService,
    composer: ComposerService,
    feed: Arc<Mutex<Feed>>,
    snapshot: Arc<watch::Sender<SessionsSnapshot>>,
    task: Arc<FeedTask>,
}

#[derive(Deserialize)]
struct SessionPage {
    sessions: Vec<Value>,
    #[serde(default)]
    total: usize,
}

enum FeedEnd {
    LinkGone,
    Ended,
    Restart,
}

impl SessionsService {
    pub fn new(
        client: Client,
        ui: UiStateService,
        projects: ProjectsService,
        composer: ComposerService,
    ) -> Self {
        Self {
            client,
            ui,
            projects,
            composer,
            feed: Arc::new(Mutex::new(Feed::default())),
            snapshot: Arc::new(watch::channel(SessionsSnapshot::default()).0),
            task: Arc::new(FeedTask(Mutex::new(None))),
        }
    }

    pub fn snapshot(&self) -> SessionsSnapshot {
        self.snapshot.borrow().clone()
    }

    pub fn changes(&self) -> watch::Receiver<SessionsSnapshot> {
        self.snapshot.subscribe()
    }

    /// Starts following the desktop's list (once); it stops with the service.
    pub fn start(&self) {
        let mut task = self.task.0.lock().unwrap();
        if task.is_some() {
            return;
        }
        let this = self.clone_detached();
        *task = Some(
            self.client
                .runtime()
                .spawn(async move { this.follow().await })
                .abort_handle(),
        );
    }

    /// A clone for the feed task that does not keep the task itself alive.
    fn clone_detached(&self) -> Detached {
        Detached {
            client: self.client.clone(),
            ui: self.ui.clone(),
            projects: self.projects.clone(),
            composer: self.composer.clone(),
            feed: self.feed.clone(),
            snapshot: self.snapshot.clone(),
        }
    }

    fn detached(&self) -> Detached {
        self.clone_detached()
    }

    /// Runs `future` on the link's runtime (for its timers); awaitable anywhere.
    fn on_runtime<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> impl Future<Output = T> + 'static {
        run_on(self.client.runtime(), future)
    }

    pub fn profile_runtime(&self) -> Option<RuntimeChoice> {
        self.feed.lock().unwrap().profile.clone()
    }

    fn profile_agent(&self) -> AgentKind {
        self.profile_runtime()
            .map_or_else(AgentKind::claude_code, |r| r.agent)
    }

    pub fn set_profile_agent(&self, agent: AgentKind) {
        {
            let mut feed = self.feed.lock().unwrap();
            feed.profile_revision += 1;
            feed.profile = Some(RuntimeChoice::new(agent));
        }
        self.detached().publish();
    }

    fn windowed(&self) -> bool {
        self.feed.lock().unwrap().windowed
    }

    async fn page(&self, query: &[(&str, String)]) -> Result<SessionPage, ApiError> {
        let mut request = RawRequest::route(&routes::SESSION_LIST, &[]);
        for (key, value) in query {
            request = request.query(*key, value.clone());
        }
        self.client.json(request).await
    }

    /// The task rows once the first snapshot of the connection arrived.
    async fn current_rows(&self) -> Result<Vec<TaskRow>, ApiError> {
        let mut changes = self.snapshot.subscribe();
        let ready = self.on_runtime(async move {
            tokio::time::timeout(SNAPSHOT_DEADLINE, changes.wait_for(|s| s.received))
                .await
                .is_ok_and(|r| r.is_ok())
        });
        if !ready.await {
            return Err(ApiError::from(LinkError::Timeout));
        }
        Ok(self.feed.lock().unwrap().rows.values().cloned().collect())
    }

    /// "Show more": the next page of the project's list; the window keeps it
    /// across reconnects. A host without the window already sent everything.
    pub async fn show_more(&self, project_id: &str) -> Result<(), ApiError> {
        let (windowed, page, sort) = {
            let feed = self.feed.lock().unwrap();
            (
                feed.windowed,
                feed.window.next_page(project_id),
                feed.window.sort_mode,
            )
        };
        if !windowed {
            return Ok(());
        }
        let result = self
            .page(&[
                ("project_id", project_id.to_owned()),
                ("sort", sort.as_str().to_owned()),
                ("offset", page.0.to_string()),
                ("limit", page.1.to_string()),
            ])
            .await?;
        let detached = self.detached();
        for value in &result.sessions {
            detached.apply_task(value);
        }
        self.feed.lock().unwrap().window.extend(project_id, page);
        Ok(())
    }

    async fn local_matches(
        &self,
        query: &str,
        archived: bool,
        scope: ProjectScope<'_>,
    ) -> Result<Vec<TaskRow>, ApiError> {
        let pattern = search_pattern(query);
        let agent = self.profile_agent();
        let rows = self.current_rows().await?;
        let projects = self.projects.rows();
        let names: HashMap<_, _> = projects.iter().map(|p| (&p.id, p.name.as_str())).collect();
        let mut matches: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                row.is_archived() == archived
                    && scope.covers(&row.project_id)
                    && (query.trim().is_empty()
                        || pattern.as_ref().is_some_and(|needle| {
                            let name = names.get(&row.project_id).copied().unwrap_or_default();
                            row.summary(&agent).search_rank(needle, name).is_some()
                        }))
            })
            .collect();
        matches.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        Ok(matches)
    }

    /// Live matches, newest first. Page through the host's window before ranking.
    pub async fn search(&self, query: &str) -> Result<Vec<SessionSummary>, ApiError> {
        let needle = query.trim();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let agent = self.profile_agent();
        if !self.windowed() {
            return Ok(self
                .local_matches(needle, false, ProjectScope::Every)
                .await?
                .iter()
                .map(|r| r.summary(&agent))
                .collect());
        }
        let mut offset = 0;
        let mut found = Vec::new();
        let mut searched = HashMap::new();
        loop {
            let page = self
                .page(&[
                    ("q", needle.to_owned()),
                    ("limit", "200".to_owned()),
                    ("offset", offset.to_string()),
                ])
                .await?;
            if page.sessions.is_empty() {
                break;
            }
            offset += page.sessions.len();
            for value in page.sessions {
                if let Some(row) = TaskRow::decode(&value) {
                    if searched.insert(row.id.clone(), value).is_none() {
                        found.push(row.summary(&agent));
                    }
                }
            }
            if offset >= page.total {
                break;
            }
        }
        self.feed.lock().unwrap().searched = searched;
        Ok(found)
    }

    /// Holds a session the window does not (a search result, a pin made
    /// elsewhere) and keeps it across reconnects.
    pub async fn hold(&self, session_ids: &[String]) {
        self.detached().hold(session_ids).await
    }

    /// A page of the archive of the projects in `scope`, newest first.
    pub async fn archived(
        &self,
        scope: ProjectScope<'_>,
        query: &str,
        offset: usize,
    ) -> Result<ArchivedPage, ApiError> {
        // No project to ask about: an unscoped request would list every project's archive.
        if let ProjectScope::Only([]) = scope {
            return Ok(ArchivedPage::default());
        }
        let agent = self.profile_agent();
        let needle = query.trim();
        let entry = |row: &TaskRow| ArchivedSession {
            session: row.summary(&agent),
            archived_at: row.updated_at,
        };
        if !self.windowed() {
            let matching = self.local_matches(needle, true, scope).await?;
            return Ok(ArchivedPage {
                total: matching.len(),
                sessions: matching
                    .iter()
                    .skip(offset)
                    .take(ArchivedPage::SIZE)
                    .map(entry)
                    .collect(),
            });
        }
        let mut query = vec![
            ("archived", "true".to_owned()),
            ("offset", offset.to_string()),
            ("limit", ArchivedPage::SIZE.to_string()),
        ];
        match scope {
            ProjectScope::Every => {}
            ProjectScope::Only([id]) => query.push(("project_id", id.clone())),
            ProjectScope::Only(ids) => query.push(("project_ids", ids.join(","))),
        }
        if !needle.is_empty() {
            query.push(("q", needle.to_owned()));
        }
        let result = self.page(&query).await?;
        Ok(ArchivedPage {
            sessions: result
                .sessions
                .iter()
                .filter_map(TaskRow::decode)
                .map(|r| entry(&r))
                .collect(),
            total: result.total,
        })
    }

    /// archiveTask of use-archived-sessions.ts: stop the run, then set
    /// `cancelled`. A run that is already gone (404) counts as stopped.
    pub async fn archive(&self, session_id: &str, stopping_run: bool) -> Result<(), ApiError> {
        if stopping_run {
            let response = self
                .client
                .send(RawRequest::route(&routes::TASK_CANCEL, &[session_id]))
                .await?;
            if response.status() != 404 {
                decode_json::<Value>(response)?;
            }
        }
        self.set_status(session_id, ARCHIVED_STATUS).await
    }

    /// Changes the session's icon on the host (`PATCH /v1/sessions/:id`).
    pub async fn set_icon(&self, session_id: &str, icon: &str) -> Result<(), ApiError> {
        let patch = UpdateSession {
            icon: Some(icon.to_owned()),
            ..Default::default()
        };
        let _ = self
            .client
            .route(&SESSION_UPDATE, &[session_id], &[], Some(&patch))
            .await?;
        self.snapshot.send_modify(|snap| {
            let mut sessions = (*snap.sessions).clone();
            if let Some(target) = sessions.iter_mut().find(|s| s.id == session_id) {
                target.icon = (!icon.is_empty()).then(|| icon.to_owned());
                snap.sessions = Arc::new(sessions);
            }
        });
        Ok(())
    }

    pub async fn restore(&self, session_id: &str, status: &str) -> Result<(), ApiError> {
        self.set_status(session_id, status).await
    }

    async fn set_status(&self, id: &str, status: &str) -> Result<(), ApiError> {
        let status = TaskStatus::deserialize(status.into_deserializer()).map_err(
            |e: serde::de::value::Error| ApiError::new(ErrorCode::InvalidRequest, e.to_string()),
        )?;
        let request = RawRequest::route(&routes::TASK_STATUS, &[id])
            .body(&UpdateTaskStatusRequest { status });
        let body: Value = self.client.json(request).await?;
        if let Some(task) = body.get("task") {
            self.detached().apply_task(task);
        }
        Ok(())
    }

    pub async fn delete_plan(&self, session_id: &str) -> Result<SessionDeletePlan, ApiError> {
        self.client
            .json(RawRequest::route(&routes::TASK_DELETE_PLAN, &[session_id]))
            .await
    }

    /// Deletes the conversation, its logs and the worktrees only it uses; the branch stays.
    pub async fn delete(&self, session_id: &str) -> Result<(), ApiError> {
        let _: Value = self
            .client
            .json(RawRequest::route(&routes::TASK_DELETE, &[session_id]))
            .await?;
        Ok(())
    }

    /// The session's status on the host now, live or archived; None when gone.
    pub async fn status(&self, session_id: &str) -> Result<Option<String>, ApiError> {
        match self.client.route(&SESSION, &[session_id], &[], None).await {
            Ok(view) => Ok(Some(view.status)),
            Err(error) if error.is(ErrorCode::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Creates the session without starting it (`POST /v1/sessions`), then
    /// starts its first turn with the composer's settings
    /// (`POST /rpc/tasks/:id/messages`), as the desktop's composer does.
    pub async fn start_session(
        &self,
        request: NewSessionRequest,
    ) -> Result<SessionSummary, ApiError> {
        let text = request.prompt.trim();
        if text.is_empty() && request.references.is_empty() && request.images.is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "A prompt is required.",
            ));
        }
        if request.execution_location == ExecutionLocation::Cloud
            && !request.runtime.agent.runs_in_cloud()
        {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "This agent runs only on your Mac.",
            ));
        }
        let message = ComposedMessage {
            text: text.to_owned(),
            references: request.references.clone(),
            images: request.images.clone(),
            runtime: request.runtime.clone(),
            use_worktree: request.use_worktree,
            target_branch: request.base_branch.clone(),
            execution_location: Some(request.execution_location),
        };
        let payload = self.composer.payload(&request.project_id, &message).await?;
        let new_session = NewSession {
            project: request.project_id.clone(),
            prompt: payload.prompt.clone(),
            title: None,
            agent: Default::default(),
            refs: Vec::new(),
            images: Vec::new(),
            start: false,
        };
        let created = self
            .client
            .route(&SESSION_CREATE, &[], &[], Some(&new_session))
            .await?;
        let session_id = created.session.id.to_string();
        self.composer
            .deliver(&session_id, &payload, Delivery::Send)
            .await?;
        let view = created.session;
        let started = SessionSummary {
            short_id: short_id(&session_id),
            id: session_id,
            project_id: request.project_id,
            title: (!view.title.is_empty()).then_some(view.title),
            status: "in_progress".into(),
            is_running: true,
            awaiting_input: false,
            worktree_deleted: false,
            delegated_from_id: None,
            forked_from_title: None,
            note: None,
            summary: None,
            agent: request.runtime.agent.clone(),
            last_executor: Some(request.runtime.agent.raw().to_owned()),
            model: request.runtime.model.clone(),
            branch: view.branch,
            target_branch: request.base_branch,
            icon: None,
            merge_state: None,
            created_at: view.created_at,
            updated_at: view.updated_at,
        };
        self.feed
            .lock()
            .unwrap()
            .starting
            .insert(started.id.clone(), started.clone());
        self.detached().publish();
        Ok(started)
    }

    /// "Continue in new session" / "Continue in new worktree": fork into a new
    /// idle session. `workspace` is sent only where there is a checkout to
    /// choose (not for General chats).
    pub async fn continue_session(
        &self,
        session_id: &str,
        checkout: ContinuationCheckout,
        is_scratch: bool,
        now: DateTime<Utc>,
    ) -> Result<SessionSummary, ApiError> {
        let failed = || ApiError::new(ErrorCode::Internal, "Could not continue in a new session");
        let body = ForkRequest {
            workspace: (!is_scratch).then(|| checkout.workspace()),
        };
        let forked: Value = self
            .client
            .json(RawRequest::route(&routes::TASK_FORK, &[session_id]).body(&body))
            .await
            .map_err(|_| failed())?;
        let task = forked.get("task").ok_or_else(failed)?;
        self.detached().apply_task(task);
        let row = TaskRow::decode(task).ok_or_else(failed)?;
        let _ = self.ui.mark_viewed(&row.id, now).await;
        let agent = self.profile_agent();
        Ok(row.summary(&agent))
    }
}

/// The parts of the service the feed task holds (not the task's own handle).
#[derive(Clone)]
struct Detached {
    client: Client,
    ui: UiStateService,
    projects: ProjectsService,
    composer: ComposerService,
    feed: Arc<Mutex<Feed>>,
    snapshot: Arc<watch::Sender<SessionsSnapshot>>,
}

impl Detached {
    /// Follows the desktop's list until the link stops for good.
    async fn follow(self) {
        loop {
            let capabilities = match self.client.link().capabilities(None).await {
                Ok(capabilities) => capabilities,
                Err(LinkError::Stopped | LinkError::AuthFailed | LinkError::IncompatibleApi) => {
                    return
                }
                Err(_) => continue,
            };
            let windowed = capabilities.contains(mobile_link::wire::SESSION_LIST_CAPABILITY);
            self.feed.lock().unwrap().windowed = windowed;
            // The window follows the shared sort and pins: read them before asking for it.
            if windowed && !self.ui.snapshot().loaded {
                let _ = self.ui.reload().await;
            }
            match self.consume(windowed).await {
                FeedEnd::LinkGone => return,
                FeedEnd::Restart => continue,
                FeedEnd::Ended => {
                    tokio::time::sleep(RESUBSCRIBE_DELAY).await;
                    if self.client.link().state().is_terminal() {
                        return;
                    }
                }
            }
        }
    }

    async fn consume(&self, windowed: bool) -> FeedEnd {
        let mut subscription = if windowed {
            let params = self.clone();
            self.client.subscribe(WINDOWED_STREAM, move || {
                Value::Object(params.window_params())
            })
        } else {
            self.client.subscribe(ALL_TASKS_STREAM, || json!({}))
        };
        let mut ui_changes = self.ui.changes();
        loop {
            let next = subscription.next();
            let changed = ui_changes.changed();
            futures::pin_mut!(next, changed);
            match futures::future::select(next, changed).await {
                Either::Left((event, _)) => match event {
                    Some(Ok(StreamEvent::Started)) => {
                        // The rows stay until the new snapshot replaces the collection.
                        let shared = self.clone();
                        tokio::spawn(async move { shared.refresh_shared().await });
                    }
                    Some(Ok(StreamEvent::Message(message))) => {
                        if let StreamFrame::JsonPatch(patch) = stream_frame(message) {
                            self.apply_frame(&patch);
                        }
                    }
                    Some(Err(
                        LinkError::Stopped | LinkError::AuthFailed | LinkError::IncompatibleApi,
                    )) => return FeedEnd::LinkGone,
                    Some(Err(error)) => {
                        tracing::warn!(%error, "session list stream ended; subscribing again");
                        return FeedEnd::Ended;
                    }
                    None => return FeedEnd::Ended,
                },
                Either::Right((Err(_), _)) => return FeedEnd::LinkGone,
                Either::Right((Ok(()), _)) => {
                    if windowed && self.follow_preferences() {
                        return FeedEnd::Restart;
                    }
                }
            }
        }
    }

    /// A new sort asks the host for another window (true); pins outside the
    /// window are fetched.
    fn follow_preferences(&self) -> bool {
        let preferences = self.ui.snapshot().preferences();
        let (restart, missing) = {
            let feed = self.feed.lock().unwrap();
            let restart = feed
                .subscribed_sort
                .is_some_and(|sort| sort != preferences.sort_mode);
            let missing: Vec<String> = if feed.ready {
                preferences
                    .pins
                    .keys()
                    .filter(|id| !feed.rows.contains_key(*id) && !feed.asked.contains(*id))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            (restart, missing)
        };
        if !missing.is_empty() {
            let this = self.clone();
            tokio::spawn(async move { this.hold(&missing).await });
        }
        restart
    }

    /// The windowed subscription's params: the current sort, extended
    /// projects, pins and held sessions.
    fn window_params(&self) -> Map<String, Value> {
        let preferences = self.ui.snapshot().preferences();
        let mut feed = self.feed.lock().unwrap();
        feed.window.sort_mode = preferences.sort_mode;
        feed.subscribed_sort = Some(preferences.sort_mode);
        let pins: Vec<String> = preferences.pins.keys().cloned().collect();
        let params = feed.window.params(&pins);
        if let Some(include) = params.get("include").and_then(Value::as_str) {
            let ids: Vec<String> = include.split(',').map(str::to_owned).collect();
            feed.asked.extend(ids);
        }
        params
    }

    /// What the desktop keeps outside streams: UI state, projects and the default agent.
    async fn refresh_shared(&self) {
        let profile = async {
            let revision = self.feed.lock().unwrap().profile_revision;
            if let Ok(runtime) = self.composer.default_runtime().await {
                {
                    let mut feed = self.feed.lock().unwrap();
                    if feed.profile_revision != revision {
                        return;
                    }
                    feed.profile = Some(runtime);
                }
                self.publish();
            }
        };
        let _ = futures::join!(self.ui.reload(), self.projects.reload(), profile);
    }

    async fn hold(&self, ids: &[String]) {
        let (windowed, missing, searched) = {
            let mut feed = self.feed.lock().unwrap();
            let missing: Vec<String> = ids
                .iter()
                .filter(|id| !feed.rows.contains_key(*id))
                .cloned()
                .collect();
            for id in &missing {
                feed.window.hold(id);
                feed.asked.insert(id.clone());
            }
            let searched: Vec<Value> = missing
                .iter()
                .filter_map(|id| feed.searched.get(id).cloned())
                .collect();
            (feed.windowed, missing, searched)
        };
        if !windowed || missing.is_empty() {
            return;
        }
        for value in &searched {
            self.apply_task(value);
        }
        let unknown: Vec<String> = {
            let feed = self.feed.lock().unwrap();
            missing
                .into_iter()
                .filter(|id| !feed.rows.contains_key(id))
                .take(200)
                .collect()
        };
        if unknown.is_empty() {
            return;
        }
        let request = RawRequest::route(&routes::SESSION_LIST, &[])
            .query("ids", unknown.join(","))
            .query("limit", "200");
        if let Ok(page) = self.client.json::<SessionPage>(request).await {
            for value in &page.sessions {
                self.apply_task(value);
            }
        }
    }

    /// Applies one `json_patch` payload of the list with the desktop's reducer
    /// (an operation that cannot land, such as a `remove` of a session this
    /// phone never held, is dropped on its own) and reads the rows it touched.
    fn apply_frame(&self, patch: &Value) {
        {
            let mut guard = self.feed.lock().unwrap();
            let feed = &mut *guard;
            if let Err(error) = feed.document.apply(patch) {
                tracing::error!(%error, "session list patch not applied");
                return;
            }
            let Some(tasks) = feed.document.root().get("tasks").and_then(Value::as_object) else {
                return;
            };
            match touched_task_ids(patch) {
                Some(ids) => {
                    for id in ids {
                        match tasks.get(&id).and_then(TaskRow::decode) {
                            Some(row) => feed.rows.insert(id, row),
                            None => feed.rows.remove(&id),
                        };
                    }
                }
                None => {
                    feed.rows = tasks
                        .iter()
                        .filter_map(|(id, v)| TaskRow::decode(v).map(|r| (id.clone(), r)))
                        .collect();
                }
            }
            feed.ready = true;
        }
        self.publish();
    }

    /// A task row the desktop returned from a write (or a lookup), applied
    /// ahead of its stream patch. The windowed list holds live sessions only,
    /// so an archived row leaves it.
    fn apply_task(&self, value: &Value) {
        let Some(row) = TaskRow::decode(value) else {
            return;
        };
        let escaped = row.id.replace('~', "~0").replace('/', "~1");
        let path = format!("/tasks/{escaped}");
        let leaves = row.is_archived() && self.feed.lock().unwrap().windowed;
        let operation = if leaves {
            json!({"op": "remove", "path": path})
        } else {
            json!({"op": "add", "path": path, "value": value})
        };
        self.apply_frame(&json!([operation]));
    }

    fn publish(&self) {
        let snapshot = {
            let mut guard = self.feed.lock().unwrap();
            let feed = &mut *guard;
            let fallback = AgentKind::claude_code();
            let agent = feed.profile.as_ref().map_or(&fallback, |r| &r.agent);
            // Creation and delivery can each race the stream. Keep the sent
            // choice until the desktop reports an executor for this row.
            feed.starting.retain(|id, _| {
                feed.rows
                    .get(id)
                    .is_none_or(|row| !row.is_archived() && row.last_executor.is_none())
            });
            let mut sessions: Vec<SessionSummary> = feed
                .rows
                .values()
                .filter(|r| !r.is_archived())
                .filter(|r| !feed.starting.contains_key(&r.id))
                .map(|r| r.summary(agent))
                .chain(feed.starting.values().cloned())
                .collect();
            sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
            let counts = counts_in(feed.document.root()).unwrap_or_else(|| {
                let mut counts: HashMap<String, SessionCounts> = HashMap::new();
                for row in feed.rows.values() {
                    let entry = counts.entry(row.project_id.clone()).or_default();
                    if row.is_archived() {
                        entry.archived += 1;
                    } else {
                        entry.live += 1;
                    }
                }
                counts
            });
            SessionsSnapshot {
                sessions: Arc::new(sessions),
                counts: Arc::new(counts),
                received: feed.ready,
            }
        };
        self.snapshot.send_replace(snapshot);
    }
}

/// The windowed stream's `/counts`; None on the stream of every task.
fn counts_in(document: &Value) -> Option<HashMap<String, SessionCounts>> {
    let counts = document.get("counts")?.as_object()?;
    Some(
        counts
            .iter()
            .filter_map(|(id, value)| {
                Some((
                    id.clone(),
                    SessionCounts {
                        live: value["live"].as_u64()? as usize,
                        archived: value["archived"].as_u64()? as usize,
                    },
                ))
            })
            .collect(),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::services::composer::Effort;
    use crate::services::ui_state::keys;
    use crate::services::ui_state::tests::{client, reply, router};
    use mobile_link::client::testing::{
        default_answer, ok, streaming, subscription_id, FakeDesk, Push, Received,
    };
    use mobile_link::wire::{API_GENERATION, MESSAGE_PARTS_CAPABILITY, SESSION_LIST_CAPABILITY};

    pub(crate) fn task(id: &str, project: &str, title: &str, updated: &str) -> Value {
        json!({
            "id": id, "project_id": project, "title": title, "status": "completed",
            "branch": null, "worktree_deleted": false, "active_session_id": null,
            "awaiting_input": false, "updated_at": updated, "last_executor": null,
            "last_summary": null, "note": null, "forked_from_title": null, "delegated_from_id": null,
        })
    }

    fn services(client: Client) -> (UiStateService, SessionsService) {
        let ui = UiStateService::new(client.clone());
        let projects = ProjectsService::new(client.clone(), ui.clone());
        let composer = ComposerService::new(client.clone(), projects.clone());
        let sessions = SessionsService::new(client, ui.clone(), projects, composer);
        (ui, sessions)
    }

    async fn eventually(what: &str, condition: impl Fn() -> bool) {
        for _ in 0..20_000 {
            if condition() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("never happened: {what}");
    }

    fn push_patch(desk: &FakeDesk, subscribe: &Received, operations: Value) {
        desk.push(Push::Text(streaming(
            &subscribe.id,
            json!({"type": "message", "subscriptionId": subscription_id(&subscribe.id),
                   "data": {"type": "json_patch", "payload": operations}}),
        )));
    }

    fn windowed_desk(desk: &FakeDesk, ui_state: Value) {
        let ui_state = Arc::new(Mutex::new(ui_state));
        desk.answer(move |r| match (r.method.as_str(), router(r)) {
            ("runtime.clientCapabilities.update", _) => vec![ok(
                &r.id,
                json!({"capabilities": [MESSAGE_PARTS_CAPABILITY, SESSION_LIST_CAPABILITY], "apiGeneration": API_GENERATION}),
            )],
            (_, Some(("GET", "/rpc/ui-state"))) => {
                reply(r, 200, json!({"ui_state": ui_state.lock().unwrap().clone()}))
            }
            (_, Some(("PUT", "/rpc/ui-state"))) => {
                let mut state = ui_state.lock().unwrap();
                for (key, value) in r.params["body"].as_object().unwrap() {
                    state[key] = value.clone();
                }
                reply(r, 200, json!({"ui_state": state.clone()}))
            }
            (_, Some(("GET", "/rpc/projects"))) => reply(r, 200, json!({"projects": []})),
            (_, Some(("GET", "/rpc/executor/profile"))) => reply(r, 200, json!({"profile": {"executor": "CODEX"}})),
            (_, Some(("GET", "/rpc/session-list"))) => {
                let query = &r.params["query"];
                if query["ids"].is_string() {
                    reply(r, 200, json!({"sessions": [task("pinned", "p1", "Pinned elsewhere", "2026-11-01T00:00:00Z")], "total": 1}))
                } else if query["q"].is_string() {
                    reply(r, 200, json!({"sessions": [task("found", "p2", "Found", "2026-10-01T00:00:00Z")], "total": 1}))
                } else {
                    assert_eq!(query["project_id"], "p1");
                    assert_eq!(query["offset"], "10");
                    assert_eq!(query["limit"], "50");
                    reply(r, 200, json!({"sessions": [task("older", "p1", "Older", "2026-09-01T00:00:00Z")], "total": 1}))
                }
            }
            _ => default_answer(r),
        });
    }

    /// A windowed desk holding `tasks`. `/rpc/session-list` pages them as
    /// the host does, filtered by `archived`, `project_id`, the comma-separated
    /// `project_ids` and `q` (a title substring, ignoring case); a status write
    /// updates the task.
    pub(crate) fn archive_desk(desk: &FakeDesk, tasks: Vec<Value>) {
        let tasks = Arc::new(Mutex::new(tasks));
        desk.answer(move |r| match (r.method.as_str(), router(r)) {
            ("runtime.clientCapabilities.update", _) => vec![ok(
                &r.id,
                json!({"capabilities": [MESSAGE_PARTS_CAPABILITY, SESSION_LIST_CAPABILITY], "apiGeneration": API_GENERATION}),
            )],
            (_, Some(("GET", "/rpc/ui-state"))) => reply(r, 200, json!({"ui_state": {}})),
            (_, Some(("GET", "/rpc/projects"))) => reply(r, 200, json!({"projects": []})),
            (_, Some(("GET", "/rpc/session-list"))) => {
                let query = &r.params["query"];
                let projects: Option<Vec<&str>> = query["project_id"]
                    .as_str()
                    .map(|id| vec![id])
                    .or_else(|| query["project_ids"].as_str().map(|ids| ids.split(',').collect()));
                let archived = query["archived"] == "true";
                let needle = query["q"].as_str().map(str::to_lowercase);
                let number = |key: &str, default: usize| {
                    query[key].as_str().map_or(default, |n| n.parse().unwrap())
                };
                let tasks = tasks.lock().unwrap();
                let matching: Vec<&Value> = tasks
                    .iter()
                    .filter(|t| {
                        (t["status"] == ARCHIVED_STATUS) == archived
                            && projects.as_ref().is_none_or(|ids| {
                                ids.contains(&t["project_id"].as_str().unwrap())
                            })
                            && needle.as_ref().is_none_or(|needle| {
                                t["title"].as_str().unwrap().to_lowercase().contains(needle)
                            })
                    })
                    .collect();
                let page: Vec<&Value> = matching
                    .iter()
                    .skip(number("offset", 0))
                    .take(number("limit", usize::MAX))
                    .copied()
                    .collect();
                reply(r, 200, json!({"sessions": page, "total": matching.len()}))
            }
            (_, Some(("PATCH", path))) if path.ends_with("/status") => {
                let id = path
                    .trim_start_matches("/rpc/tasks/")
                    .trim_end_matches("/status");
                let mut tasks = tasks.lock().unwrap();
                let task = tasks.iter_mut().find(|t| t["id"] == id).unwrap();
                task["status"] = r.params["body"]["status"].clone();
                reply(r, 200, json!({"task": task.clone()}))
            }
            _ => default_answer(r),
        });
    }

    pub(crate) fn archived_task(id: &str, project: &str, title: &str, updated: &str) -> Value {
        let mut task = task(id, project, title, updated);
        task["status"] = json!(ARCHIVED_STATUS);
        task
    }

    /// The `/rpc/session-list` queries the desk received.
    fn session_list_queries(desk: &FakeDesk) -> Vec<Value> {
        desk.received("request")
            .iter()
            .filter(|r| router(r) == Some(("GET", "/rpc/session-list")))
            .map(|r| r.params["query"].clone())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn the_archive_of_some_projects_asks_the_host_about_those_alone() {
        let desk = FakeDesk::new();
        archive_desk(
            &desk,
            vec![
                archived_task("g1-a", "g1", "Draft in General", "2026-11-03T00:00:00Z"),
                archived_task("g2-a", "g2", "Draft in old General", "2026-11-02T00:00:00Z"),
                archived_task("p1-a", "p1", "Draft in a project", "2026-11-01T00:00:00Z"),
            ],
        );
        let (_, sessions) = services(client(&desk).await);
        sessions.start();
        eventually("windowed", || sessions.windowed()).await;
        let ids = |page: ArchivedPage| {
            page.sessions
                .into_iter()
                .map(|s| s.session.id)
                .collect::<Vec<_>>()
        };

        // No General project yet: nothing, and the host is not asked for every project's archive.
        let none = sessions
            .archived(ProjectScope::Only(&[]), "", 0)
            .await
            .unwrap();
        assert_eq!(none, ArchivedPage::default());
        assert!(session_list_queries(&desk).is_empty());

        let one = ["g1".to_owned()];
        assert_eq!(
            ids(sessions
                .archived(ProjectScope::Only(&one), "", 0)
                .await
                .unwrap()),
            ["g1-a"]
        );
        let sent = session_list_queries(&desk);
        assert_eq!(sent[0]["project_id"], "g1");
        assert!(sent[0]["project_ids"].is_null());

        let both = ["g1".to_owned(), "g2".to_owned()];
        let page = sessions
            .archived(ProjectScope::Only(&both), "", 0)
            .await
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(ids(page), ["g1-a", "g2-a"]);
        assert_eq!(session_list_queries(&desk)[1]["project_ids"], "g1,g2");
        assert!(session_list_queries(&desk)[1]["project_id"].is_null());
        assert_eq!(
            ids(sessions
                .archived(ProjectScope::Only(&both), "old", 0)
                .await
                .unwrap()),
            ["g2-a"]
        );

        assert_eq!(
            sessions
                .archived(ProjectScope::Every, "", 0)
                .await
                .unwrap()
                .total,
            3
        );
        sessions.client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn the_window_follows_the_shared_sort_and_pins_and_grows_with_show_more() {
        let desk = FakeDesk::new();
        windowed_desk(
            &desk,
            json!({keys::SORT_MODE: "name-asc", keys::PINS: {"pinned": "2026-12-01T00:00:00.000Z"}}),
        );
        let (ui, sessions) = services(client(&desk).await);
        sessions.start();
        eventually("subscribed", || !desk.received("subscribe").is_empty()).await;
        let subscribe = desk.received("subscribe")[0].clone();
        assert_eq!(subscribe.params["stream"], WINDOWED_STREAM);
        assert_eq!(
            subscribe.params["params"],
            json!({"sort": "name-asc", "limit": "10", "include": "pinned"})
        );
        push_patch(
            &desk,
            &subscribe,
            json!([
                {"op": "replace", "path": "/tasks", "value": {
                    "s1": task("s1", "p1", "Newest", "2026-12-03T00:00:00Z"),
                    "s2": task("s2", "p1", "Older", "2026-12-02T00:00:00Z"),
                }},
                {"op": "replace", "path": "/counts", "value": {"p1": {"live": 12, "archived": 3}}},
            ]),
        );
        eventually("snapshot", || sessions.snapshot().received).await;
        let snapshot = sessions.snapshot();
        assert_eq!(
            snapshot
                .sessions
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["s1", "s2"]
        );
        assert_eq!(
            snapshot.counts["p1"],
            SessionCounts {
                live: 12,
                archived: 3
            }
        );
        eventually("profile agent", || {
            sessions.snapshot().sessions[0].agent.raw() == "CODEX"
        })
        .await;

        // A removal of a session the phone never held is ignored; a single task updates.
        push_patch(
            &desk,
            &subscribe,
            json!([
                {"op": "remove", "path": "/tasks/never-held"},
                {"op": "replace", "path": "/tasks/s2", "value": task("s2", "p1", "Renamed", "2026-12-04T00:00:00Z")},
            ]),
        );
        eventually("patched", || sessions.snapshot().sessions[0].id == "s2").await;
        assert_eq!(
            sessions.snapshot().sessions[0].title.as_deref(),
            Some("Renamed")
        );

        sessions.show_more("p1").await.unwrap();
        assert!(sessions.snapshot().sessions.iter().any(|s| s.id == "older"));
        let found = sessions.search("found").await.unwrap();
        assert_eq!(found[0].id, "found");
        sessions.hold(&["found".to_owned()]).await;
        assert!(sessions.snapshot().sessions.iter().any(|s| s.id == "found"));

        // Another sort starts the subscription over with the new window.
        ui.set_sort_mode(SessionSortMode::Recent).await.unwrap();
        eventually("resubscribed", || desk.received("subscribe").len() == 2).await;
        let params = &desk.received("subscribe")[1].params["params"];
        assert_eq!(params["sort"], "recent");
        assert_eq!(params["project_limits"], "p1:60");
        assert!(params["include"].as_str().unwrap().contains("found"));
        sessions.client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_without_the_window_streams_every_task_and_the_phone_searches_them() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/projects")) => reply(
                r,
                200,
                json!({"projects": [
                    {"id": "p1", "name": "Shop", "git_repo_path": "/shop", "is_general": false}
                ]}),
            ),
            _ => default_answer(r),
        });
        let (_, sessions) = services(client(&desk).await);
        sessions.start();
        eventually("subscribed", || !desk.received("subscribe").is_empty()).await;
        let subscribe = desk.received("subscribe")[0].clone();
        assert_eq!(subscribe.params["stream"], ALL_TASKS_STREAM);
        let archived = archived_task("a1", "p1", "Old work", "2026-11-01T00:00:00Z");
        let mut details = task("s2", "p2", "Unrelated", "2026-12-02T00:00:00Z");
        details["last_summary"] = json!("請求書 PDF");
        details["note"] = json!("a.b");
        details["branch"] = json!("feature/OAuth");
        push_patch(
            &desk,
            &subscribe,
            json!([{"op": "replace", "path": "/tasks", "value": {
                "s1": task("s1", "p1", "Checkout flow", "2026-12-03T00:00:00Z"),
                "s2": details,
                "a1": archived,
                "g1-a": archived_task("g1-a", "g1", "Chat", "2026-10-03T00:00:00Z"),
                "g2-a": archived_task("g2-a", "g2", "Older chat", "2026-10-02T00:00:00Z"),
            }}]),
        );
        eventually("snapshot", || sessions.snapshot().received).await;
        assert_eq!(sessions.snapshot().sessions.len(), 2);
        assert_eq!(
            sessions.snapshot().counts["p1"],
            SessionCounts {
                live: 1,
                archived: 1
            }
        );
        eventually("projects", || !sessions.projects.rows().is_empty()).await;
        // By title, or by project name.
        assert_eq!(sessions.search("checkout").await.unwrap().len(), 1);
        assert_eq!(sessions.search("shop").await.unwrap()[0].id, "s1");
        for term in ["請求書", "a.b", "oauth"] {
            assert_eq!(sessions.search(term).await.unwrap()[0].id, "s2");
        }
        assert!(sessions.search("a*b").await.unwrap().is_empty());
        assert_eq!(
            sessions
                .archived(ProjectScope::Every, "shop", 0)
                .await
                .unwrap()
                .total,
            1
        );
        let shop = ["p1".to_owned()];
        let page = sessions
            .archived(ProjectScope::Only(&shop), "", 0)
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.sessions[0].session.id, "a1");
        // Several projects: theirs alone; none: nothing at all.
        let generals = ["g1".to_owned(), "g2".to_owned()];
        let chats = sessions
            .archived(ProjectScope::Only(&generals), "", 0)
            .await
            .unwrap();
        assert_eq!(
            chats
                .sessions
                .iter()
                .map(|s| s.session.id.as_str())
                .collect::<Vec<_>>(),
            ["g1-a", "g2-a"]
        );
        assert_eq!(
            sessions
                .archived(ProjectScope::Only(&[]), "", 0)
                .await
                .unwrap(),
            ArchivedPage::default()
        );
        sessions.client.link().stop();
    }

    /// The desktop drops a list operation it cannot apply and applies the rest
    /// of the frame, so one stale update never freezes the list.
    #[tokio::test(start_paused = true)]
    async fn an_unapplicable_list_operation_does_not_hold_back_the_rest_of_its_frame() {
        let desk = FakeDesk::new();
        desk.answer(default_answer);
        let (_, sessions) = services(client(&desk).await);
        sessions.start();
        eventually("subscribed", || !desk.received("subscribe").is_empty()).await;
        let subscribe = desk.received("subscribe")[0].clone();
        push_patch(
            &desk,
            &subscribe,
            json!([{"op": "replace", "path": "/tasks", "value": {
                "s1": task("s1", "p1", "Checkout flow", "2026-12-03T00:00:00Z"),
            }}]),
        );
        eventually("snapshot", || sessions.snapshot().received).await;
        push_patch(
            &desk,
            &subscribe,
            json!([
                {"op": "replace", "path": "/tasks/gone/title", "value": "Renamed"},
                {"op": "add", "path": "/tasks/s2", "value": task("s2", "p1", "Payments", "2026-12-04T00:00:00Z")},
            ]),
        );
        eventually("the new session", || {
            sessions.snapshot().sessions.len() == 2
        })
        .await;
        assert_eq!(sessions.snapshot().sessions[0].id, "s2");
        sessions.client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn archiving_stops_the_run_and_a_missing_run_counts_as_stopped() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("POST", "/rpc/tasks/s1/cancel")) => reply(r, 404, json!({"message": "no run"})),
            Some(("PATCH", "/rpc/tasks/s1/status")) => {
                let mut row = task("s1", "p1", "T", "2026-12-04T00:00:00Z");
                row["status"] = r.params["body"]["status"].clone();
                reply(r, 200, json!({"task": row}))
            }
            Some(("GET", "/rpc/tasks/s1/delete-plan")) => reply(r, 200, json!({"branch": "b", "worktrees": ["/w"], "uncommitted_files": 2})),
            Some(("DELETE", "/rpc/tasks/s1")) => reply(r, 200, json!({})),
            Some(("GET", "/v1/sessions/gone")) => reply(r, 404, json!({"ok": false, "error": {"code": "not_found", "message": "no"}, "meta": {"runtime_id": null, "contract_rev": "x"}})),
            _ => default_answer(r),
        });
        let (_, sessions) = services(client(&desk).await);
        sessions.archive("s1", true).await.unwrap();
        let sent: Vec<_> = desk
            .received("request")
            .iter()
            .map(|r| r.params["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(sent, ["/rpc/tasks/s1/cancel", "/rpc/tasks/s1/status"]);
        // The written row (archived) does not join the list.
        assert!(sessions.snapshot().sessions.is_empty());
        sessions.restore("s1", RESTORED_STATUS).await.unwrap();
        assert_eq!(sessions.snapshot().sessions[0].status, "pending");
        let plan = sessions.delete_plan("s1").await.unwrap();
        assert_eq!(plan.uncommitted_files, Some(2));
        sessions.delete("s1").await.unwrap();
        assert_eq!(sessions.status("gone").await.unwrap(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn starting_a_session_creates_it_then_sends_its_first_turn_with_the_composer_settings() {
        let desk = FakeDesk::new();
        let id = "0a1b2c3d-0000-4000-8000-000000000001";
        desk.answer(move |r| match router(r) {
            Some(("POST", "/v1/sessions")) => {
                assert_eq!(r.params["body"]["start"], false);
                reply(r, 200, json!({"ok": true, "result": {"session": {
                    "id": id, "slug": null, "title": "", "project": {"id": "8f1b2c3d-0000-4000-8000-000000000002", "slug": "shop", "name": "Shop", "path": "/shop"},
                    "state": "idle", "status": "pending", "agent": null, "branch": "chro/x", "worktree": null,
                    "note": null, "summary": null, "turn": null, "queue": [], "parent": null, "children": [],
                    "created_at": "2026-12-04T00:00:00Z", "updated_at": "2026-12-04T00:00:00Z"
                }, "turn": null}, "meta": {"runtime_id": null, "contract_rev": "x"}}))
            }
            Some(("GET", "/rpc/projects")) => reply(r, 200, json!({"projects": [{"id": "p1", "name": "Shop", "git_repo_path": "/shop"}]})),
            Some(("GET", "/rpc/skills")) => reply(r, 200, json!({"skills": [{"id": "sk-1", "name": "chro", "description": "", "source": "user_claude"}]})),
            Some(("POST", path)) if path.ends_with("/messages") => reply(r, 200, json!({})),
            _ => default_answer(r),
        });
        let (_, sessions) = services(client(&desk).await);
        let mut runtime = RuntimeChoice::new(AgentKind::claude_code());
        runtime.model = Some("Opus".into());
        runtime.effort = Some(Effort::High);
        let started = sessions
            .start_session(NewSessionRequest {
                project_id: "p1".into(),
                prompt: "  Fix the cart  ".into(),
                runtime,
                base_branch: Some("main".into()),
                use_worktree: true,
                execution_location: ExecutionLocation::Computer,
                references: vec![
                    ComposerReference {
                        kind: ReferenceKind::File,
                        label: "@a.rs".into(),
                        target: "src/a.rs".into(),
                    },
                    ComposerReference {
                        kind: ReferenceKind::Skill,
                        label: "#chro".into(),
                        target: "chro".into(),
                    },
                ],
                images: vec![],
            })
            .await
            .unwrap();
        assert_eq!(started.id, id);
        assert_eq!(started.short_id, "0a1b");
        sessions.set_profile_agent(AgentKind("ANTIGRAVITY".into()));
        assert_eq!(sessions.snapshot().sessions[0], started);
        let mut row = task(id, "p1", "Shop", "2026-12-04T00:00:01Z");
        sessions.detached().apply_task(&row);
        assert_eq!(sessions.snapshot().sessions[0], started);
        row["last_executor"] = json!("CLAUDE_CODE");
        sessions.detached().apply_task(&row);
        assert_eq!(sessions.snapshot().sessions.len(), 1);
        assert_eq!(
            sessions.snapshot().sessions[0].title.as_deref(),
            Some("Shop")
        );
        assert!(started.is_running);
        let message = desk
            .received("request")
            .into_iter()
            .find(|r| r.params["path"].as_str().unwrap().ends_with("/messages"))
            .unwrap()
            .params["body"]
            .clone();
        assert_eq!(message["prompt"], "<context>\n<file path=\"src/a.rs\" />\n</context>\n<skills_context>\n<skill id=\"sk-1\" name=\"chro\" />\n</skills_context>\nFix the cart");
        assert_eq!(
            message["executor_profile_id"],
            json!({"executor": "CLAUDE_CODE", "model": "opus", "reasoning_effort": "high"})
        );
        assert_eq!(message["target_branch"], "main");
        assert_eq!(message["use_worktree"], true);
        assert_eq!(message["selected_skill_ids"], json!(["sk-1"]));
        assert_eq!(
            message["context_refs"],
            json!([{"kind": "file", "task_id": null, "target_task_id": null, "session_id": null, "target_session_id": null, "path": "src/a.rs", "branch": null, "mode": "link", "label": null, "metadata": null}])
        );
        assert_eq!(message["execution_location"], "computer");
        let error = sessions
            .start_session(NewSessionRequest {
                project_id: "p1".into(),
                prompt: " ".into(),
                runtime: RuntimeChoice::new(AgentKind::claude_code()),
                base_branch: None,
                use_worktree: false,
                execution_location: ExecutionLocation::Computer,
                references: vec![],
                images: vec![],
            })
            .await
            .unwrap_err();
        assert_eq!(error.message, "A prompt is required.");
    }

    #[tokio::test(start_paused = true)]
    async fn continuing_forks_with_the_checkout_and_marks_the_fork_viewed() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("POST", "/rpc/tasks/s1/fork")) => {
                if r.params["body"] == json!({"workspace": "new_worktree"}) {
                    reply(
                        r,
                        200,
                        json!({"task": task("s2", "p1", "Fork", "2026-12-04T00:00:00Z")}),
                    )
                } else {
                    reply(r, 409, json!({"message": "running"}))
                }
            }
            Some(("PUT", "/rpc/ui-state")) => {
                reply(r, 200, json!({"ui_state": r.params["body"].clone()}))
            }
            _ => default_answer(r),
        });
        let (ui, sessions) = services(client(&desk).await);
        let now = DateTime::parse_from_rfc3339("2026-12-04T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let fork = sessions
            .continue_session("s1", ContinuationCheckout::NewWorktree, false, now)
            .await
            .unwrap();
        assert_eq!(fork.id, "s2");
        assert_eq!(ui.snapshot().preferences().viewed_at["s2"], now);
        let error = sessions
            .continue_session("s1", ContinuationCheckout::SameCheckout, true, now)
            .await
            .unwrap_err();
        assert_eq!(error.message, "Could not continue in a new session");
    }

    #[test]
    fn a_patch_names_the_tasks_it_touches() {
        assert_eq!(
            touched_task_ids(&json!([
                {"op": "replace", "path": "/tasks/a~1b/title", "value": "t"},
                {"op": "replace", "path": "/counts/p", "value": {"live": 1, "archived": 0}}
            ])),
            Some(vec!["a/b".to_owned()])
        );
        assert_eq!(
            touched_task_ids(&json!([{"op": "replace", "path": "/tasks", "value": {}}])),
            None
        );
    }

    #[test]
    fn the_window_asks_for_pins_and_held_sessions() {
        let mut window = SessionListWindow::default();
        window.extend("p", window.next_page("p"));
        window.hold("h1");
        window.hold("h2");
        let params = window.params(&["z".to_owned(), "h1".to_owned()]);
        assert_eq!(params["project_limits"], "p:60");
        assert_eq!(params["include"], "h1,z,h2");
    }
}
