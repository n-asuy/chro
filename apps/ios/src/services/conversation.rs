//! One session's conversation over the link.
//!
//! A `ConversationFeed` follows the streams the desktop's session view reads:
//! the runs, their task sessions (each turn's prompt), the queue, each shown
//! run's log (entries and approvals), and for the selected run its branch.
//! The run streams open on a window of the newest runs and then change run by
//! run; runs older than the window are read a page at a time as the reader
//! goes back. Live runs stream; finished runs are replayed as they come to be
//! shown, three at a time ("Load earlier history"). The session's own facts,
//! its references and the actions (send, stop, answer) use the operator API.
pub mod cloud_result;
pub mod images;
pub mod links;
pub mod model;
pub mod relations;
pub mod web;
pub mod wire;

pub use model::*;

use super::checkout::PanelCalls;
use super::{run_on, stream_frame, Client};
use crate::api::ApiError;
use backend_protocol::{PatchDocument, StreamFrame};
use futures::future::join_all;
use mobile_link::client::{LinkError, RawRequest, StreamEvent, Subscription};
use mobile_link::routes;
use serde::Serialize;
use serde_json::{json, Value};
use server_contract::operator::{
    api::{MessageAccepted, SendMessage, SessionState, SessionView, UpdateSession, WhenBusy},
    routes::{
        APPROVALS, APPROVAL_RESPOND, SESSION, SESSION_CANCEL, SESSION_DIFF, SESSION_SEND,
        SESSION_UNQUEUE, SESSION_UPDATE,
    },
    ErrorCode,
};
use server_contract::{
    ForkRequest, ForkWorkspace, KeyedEvent, KeyedPatchReader, RunWindow, RunWindowMeta,
    TaskContextRef, TaskContextRefsEnvelope, RUN_WINDOW_PATH, TURN_PAGE_SIZE,
};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use wire::{Run, RunLog, TaskSession};

const RUNS_STREAM: &str = "/streams/tasks/:task_id/runs";
const SESSIONS_STREAM: &str = "/streams/tasks/:task_id/sessions";
const QUEUE_STREAM: &str = "/streams/tasks/:task_id/queue";
const LOG_STREAM: &str = "/streams/task-runs/:id/logs";
const REPO_EVENTS_STREAM: &str = "/streams/task-runs/:id/repo-events";

/// The wait before an ended or failed stream is subscribed again.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(2);
/// How long a document stream's snapshot may take (FIRST_MESSAGE_TIMEOUT_MS).
pub const FIRST_MESSAGE_LIMIT: Duration = Duration::from_secs(15);
/// Silence after which a replay is given up as incomplete (HISTORIC_LOAD_IDLE_TIMEOUT_MS).
pub const REPLAY_IDLE_LIMIT: Duration = Duration::from_secs(30);
/// The waits before an incomplete replay is tried again (HISTORY_RETRY_BACKOFF_MS).
pub const REPLAY_BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// `conversationHistoryLoadFailed`.
pub const LOAD_FAILED: &str = "Couldn't load conversation history";

pub(crate) const PREFETCH_LIMIT: usize = 6;
const WARM_LIMIT: usize = 8;
const WARM_TTL: Duration = Duration::from_secs(90);

// The navigator constructs a fresh service per screen. Link state channel
// identity is shared by client clones and unique to this connection.
struct Pool {
    link: watch::Receiver<mobile_link::client::LinkState>,
    state: Mutex<WarmState>,
}

#[derive(Default)]
struct WarmState {
    enabled: bool,
    entries: Vec<WarmEntry>,
    pending: Vec<String>,
    worker: Option<AbortHandle>,
}

struct WarmEntry {
    feed: ConversationFeed,
    preferred: bool,
}

impl Pool {
    fn for_client(client: &Client) -> Arc<Self> {
        static POOLS: Mutex<Vec<Weak<Pool>>> = Mutex::new(Vec::new());
        let link = client.link().states();
        let mut pools = POOLS.lock().unwrap();
        pools.retain(|weak| weak.strong_count() > 0);
        if let Some(pool) = pools
            .iter()
            .filter_map(Weak::upgrade)
            .find(|p| p.link.same_channel(&link))
        {
            return pool;
        }
        let pool = Arc::new(Self {
            link,
            state: Mutex::default(),
        });
        pools.push(Arc::downgrade(&pool));
        pool
    }
}

impl Drop for WarmState {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

impl WarmState {
    fn insert(&mut self, client: &Client, id: &str, preferred: bool) -> ConversationFeed {
        let feed = ConversationFeed::start(client.clone(), id.to_owned());
        if self.entries.len() == WARM_LIMIT {
            // Keep the rest of the requested batch when filling a miss.
            let oldest = if preferred {
                self.entries.iter().position(|e| !e.preferred).unwrap_or(0)
            } else {
                0
            };
            self.entries.remove(oldest);
        }
        self.entries.push(WarmEntry {
            feed: feed.clone(),
            preferred,
        });
        feed
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.entries.retain(|entry| {
            if Arc::strong_count(&entry.feed.owner) > 1 {
                entry.feed.touch();
            }
            entry.feed.expires() > now
        });
    }
}

/// The conversation routes of one desktop.
#[derive(Clone)]
pub struct ConversationService {
    client: Client,
    calls: PanelCalls,
    pool: Arc<Pool>,
}

impl ConversationService {
    pub fn new(client: Client) -> Self {
        Self {
            pool: Pool::for_client(&client),
            calls: PanelCalls::new(client.clone()),
            client,
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// A workspace opts in by warming its list. Standalone feeds keep
    /// their original lifetime, ending with the last screen.
    pub fn open(&self, session_id: &str) -> ConversationFeed {
        let mut state = self.pool.state.lock().unwrap();
        if !state.enabled {
            return ConversationFeed::start(self.client.clone(), session_id.to_owned());
        }
        state.prune();
        state.pending.retain(|id| id != session_id);
        if let Some(index) = state
            .entries
            .iter()
            .position(|e| e.feed.shared.session_id == session_id)
        {
            let entry = state.entries.remove(index);
            entry.feed.touch();
            let mut feed = entry.feed.clone();
            feed.receiver.mark_unchanged();
            state.entries.push(entry);
            return feed;
        }
        let feed = state.insert(&self.client, session_id, false);
        self.schedule(&mut state);
        feed
    }

    pub fn warm(&self, session_ids: &[String]) {
        let mut state = self.pool.state.lock().unwrap();
        state.enabled = true;
        state.prune();
        for entry in &mut state.entries {
            entry.preferred = false;
        }
        let mut pending = Vec::new();
        for id in session_ids.iter().take(PREFETCH_LIMIT) {
            if let Some(entry) = state
                .entries
                .iter_mut()
                .find(|e| e.feed.shared.session_id == *id)
            {
                entry.preferred = true;
                entry.feed.touch();
            } else if !pending.contains(id) {
                pending.push(id.clone());
            }
        }
        if state.pending != pending {
            state.pending = pending;
            self.schedule(&mut state);
        }
    }

    fn schedule(&self, state: &mut WarmState) {
        if let Some(worker) = state.worker.take() {
            worker.abort();
        }
        let weak = Arc::downgrade(&self.pool);
        let client = self.client.clone();
        let worker = self.client.runtime().spawn(async move {
            loop {
                let deadline = {
                    let Some(pool) = weak.upgrade() else { return };
                    let mut state = pool.state.lock().unwrap();
                    state.prune();
                    if !state.pending.is_empty() {
                        let id = state.pending.remove(0);
                        state.insert(&client, &id, true);
                    }
                    if state.pending.is_empty() {
                        let Some(next) = state.entries.iter().map(|e| e.feed.expires()).min()
                        else {
                            return;
                        };
                        next
                    } else {
                        Instant::now() + Duration::from_millis(60)
                    }
                };
                tokio::time::sleep_until(deadline).await;
            }
        });
        state.worker = Some(worker.abort_handle());
    }

    pub fn evict(&self, session_id: &str) {
        let mut state = self.pool.state.lock().unwrap();
        state.pending.retain(|id| id != session_id);
        state
            .entries
            .retain(|e| e.feed.shared.session_id != session_id);
        if state.entries.is_empty() && state.pending.is_empty() {
            if let Some(worker) = state.worker.take() {
                worker.abort();
            }
        }
    }

    pub fn clear_warm(&self) {
        *self.pool.state.lock().unwrap() = WarmState::default();
    }

    /// Sends the next turn; while a turn runs or messages wait, the message
    /// joins the queue (the prompt carries its context markup).
    pub fn send(
        &self,
        session_id: &str,
        prompt: String,
    ) -> impl Future<Output = Result<MessageAccepted, ApiError>> + 'static {
        self.client.route(
            &SESSION_SEND,
            &[session_id],
            &[],
            Some(&SendMessage {
                prompt,
                when_busy: WhenBusy::Queue,
                refs: Vec::new(),
                images: Vec::new(),
            }),
        )
    }

    /// Stops the running turn.
    pub fn stop(&self, session_id: &str) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let call = self.client.route(&SESSION_CANCEL, &[session_id], &[], None);
        async move { call.await.map(|_| ()) }
    }

    /// Takes a waiting message out of the queue.
    pub fn unqueue(
        &self,
        session_id: &str,
        item_id: &str,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let call = self
            .client
            .route(&SESSION_UNQUEUE, &[session_id, item_id], &[], None);
        async move { call.await.map(|_| ()) }
    }

    /// Renames the session; an empty title is refused before it is sent.
    pub fn rename(
        &self,
        session_id: &str,
        title: &str,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let title = title.trim().to_owned();
        let call = (!title.is_empty()).then(|| {
            self.client.route(
                &SESSION_UPDATE,
                &[session_id],
                &[],
                Some(&UpdateSession {
                    title: Some(title),
                    ..UpdateSession::default()
                }),
            )
        });
        async move {
            match call {
                Some(call) => call.await.map(|_| ()),
                None => Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "A title is required.",
                )),
            }
        }
    }

    /// "Continue in a new session from here": forks the session at `run_id`
    /// (`POST /rpc/task-runs/:id/fork`); the new session's id. A chat shares its
    /// directory; elsewhere the fork works in the same checkout (fork-client.ts).
    pub fn continue_from_run(
        &self,
        run_id: &str,
        is_scratch: bool,
    ) -> impl Future<Output = Result<String, ApiError>> + 'static {
        let request = RawRequest::route(&routes::RUN_FORK, &[run_id]).body(&ForkRequest {
            workspace: (!is_scratch).then_some(ForkWorkspace::Same),
        });
        let calls = self.calls.clone();
        let fork = run_on(self.client.runtime(), async move {
            calls.json::<Value>(request).await
        });
        async move {
            let unreadable =
                || ApiError::new(ErrorCode::Internal, "Could not continue in a new session");
            let forked = fork.await.map_err(|_| unreadable())?;
            forked["task"]["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(unreadable)
        }
    }

    /// Rewrites a waiting message.
    pub fn update_queued(
        &self,
        session_id: &str,
        item_id: &str,
        prompt: String,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        self.queue_call(
            RawRequest::route(&routes::TASK_QUEUE_ITEM_UPDATE, &[session_id, item_id])
                .body(&QueuedMessageEdit { prompt }),
        )
    }

    /// Puts the waiting messages in `item_ids`' order: `PUT /rpc/tasks/:id/queue {item_ids}`.
    pub fn reorder_queue(
        &self,
        session_id: &str,
        item_ids: Vec<String>,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        self.queue_call(
            RawRequest::route(&routes::TASK_QUEUE_REPLACE, &[session_id])
                .body(&QueueOrder { item_ids }),
        )
    }

    /// "Send now": stops the running turn and sends this message next.
    pub fn send_queued_now(
        &self,
        session_id: &str,
        item_id: &str,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        self.queue_call(RawRequest::route(
            &routes::TASK_QUEUE_ITEM_SEND,
            &[session_id, item_id],
        ))
    }

    fn queue_call(
        &self,
        request: RawRequest,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let calls = self.calls.clone();
        run_on(self.client.runtime(), async move {
            calls.send(request).await.map(|_| ())
        })
    }

    /// Aborts the rebase or merge the run's conflict stopped.
    pub fn abort_conflict(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        self.queue_call(RawRequest::route(&routes::RUN_CONFLICTS_ABORT, &[run_id]))
    }

    /// Resolves the conversation's path references (path links).
    pub fn path_links(&self, scope: links::LinkScope) -> links::PathLinks {
        links::PathLinks::new(self.client.clone(), scope)
    }

    /// The cloud result of `session_id` that waits for a choice.
    pub fn cloud_result(&self, session_id: &str) -> cloud_result::CloudResult {
        cloud_result::CloudResult::new(self.client.clone(), session_id.to_owned())
    }

    /// What every waiting session asks, by session id.
    pub fn waiting_approvals(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, WaitingApproval>, ApiError>> + 'static {
        let call = self.client.route(&APPROVALS, &[], &[], None);
        let client = self.client.clone();
        async move {
            let mut waiting = wire::waiting_approvals(call.await?);
            // The operator list omits policy matches. Read details only for
            // the tool cards selected for display. Older desks may omit them.
            const DETAIL: routes::DeviceRoute = routes::DeviceRoute {
                method: routes::HttpMethod::Get,
                template: "/rpc/approvals/:id",
            };
            join_all(waiting.values_mut().filter_map(|item| {
                let PendingApproval::Mcp {
                    approval_id,
                    prompt,
                } = &mut item.approval
                else {
                    return None;
                };
                let detail = client.json::<Value>(RawRequest::route(&DETAIL, &[approval_id]));
                Some(async move {
                    if let Ok(body) = detail.await {
                        let request = &body["request"];
                        if request["id"].as_str() == Some(approval_id.as_str()) {
                            prompt.policy = wire::approval_policy(request);
                        }
                    }
                })
            }))
            .await;
            Ok(waiting)
        }
    }

    /// Answers a pending question or tool-call approval.
    pub fn respond(
        &self,
        approval_id: &str,
        response: &ApprovalResponse,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let call = self.client.route(
            &APPROVAL_RESPOND,
            &[approval_id],
            &[],
            Some(&wire::respond_body(response)),
        );
        async move { call.await.map(|_| ()) }
    }
}

/// A waiting message's new text (`PATCH /rpc/tasks/:id/queue/:item_id`).
#[derive(Serialize)]
struct QueuedMessageEdit {
    prompt: String,
}

/// Every waiting message in its new order (`PUT /rpc/tasks/:id/queue`).
#[derive(Serialize)]
struct QueueOrder {
    item_ids: Vec<String>,
}

/// How a shown run's log is being read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    /// Streamed while its run is active.
    Live,
    /// Replayed because its run came to be shown.
    Shown,
    /// Replayed because the reader asked for it.
    Requested,
}

/// The documents and logs one feed holds, and the tasks reading them.
struct FeedState {
    /// The runs the run stream's window and older pages delivered.
    window: RunWindow<Run>,
    /// `window`'s runs, oldest first.
    runs: Vec<Run>,
    runs_ready: bool,
    sessions_ready: bool,
    /// The sessions (each turn's prompt) of the runs held.
    sessions: Vec<TaskSession>,
    /// A page of runs older than the window is being read.
    reading_older: bool,
    queue_document: PatchDocument,
    /// Why the runs or their prompts cannot be read now, by stream.
    document_errors: HashMap<&'static str, String>,
    logs: HashMap<String, RunLog>,
    reading: HashMap<String, Reading>,
    run_tasks: HashMap<String, AbortHandle>,
    /// Runs whose history could not be loaded.
    failed_runs: HashSet<String>,
    /// The first load has settled: every shown run was loaded or failed.
    history_settled: bool,
    live_run: Option<String>,
    /// How many finished runs are shown, newest first.
    history_limit: usize,
    facts: Option<SessionFacts>,
    /// The runs' ids and statuses the facts were read for.
    facts_key: Vec<(String, String)>,
    branch: BranchStatus,
    branch_run: Option<String>,
    branch_tasks: Vec<AbortHandle>,
    references: Vec<Reference>,
    references_state: ReferencesState,
    references_run_count: Option<usize>,
    continuation: Option<ContinuationOrigin>,
    /// The turn and history a continuation started from have been asked for.
    origin_asked: bool,
    tasks: Vec<AbortHandle>,
    closed: bool,
}

impl FeedState {
    fn new() -> Self {
        Self {
            window: RunWindow::default(),
            runs: Vec::new(),
            runs_ready: false,
            sessions_ready: false,
            sessions: Vec::new(),
            reading_older: false,
            queue_document: wire::queue_document(),
            document_errors: HashMap::new(),
            logs: HashMap::new(),
            reading: HashMap::new(),
            run_tasks: HashMap::new(),
            failed_runs: HashSet::new(),
            history_settled: false,
            live_run: None,
            history_limit: wire::HISTORY_PAGE,
            facts: None,
            facts_key: Vec::new(),
            branch: BranchStatus::default(),
            branch_run: None,
            branch_tasks: Vec::new(),
            references: Vec::new(),
            references_state: ReferencesState::Loading,
            references_run_count: None,
            continuation: None,
            origin_asked: false,
            tasks: Vec::new(),
            closed: false,
        }
    }

    /// Applies what the run stream changed.
    fn apply_runs(&mut self, changes: Vec<KeyedEvent>) {
        for change in changes {
            match change {
                KeyedEvent::Snapshot { rows, meta } => {
                    let has_older = meta
                        .and_then(|meta| serde_json::from_value::<RunWindowMeta>(meta).ok())
                        .is_some_and(|meta| meta.has_older);
                    self.window
                        .reset(rows.iter().filter_map(Run::parse).collect(), has_older);
                }
                KeyedEvent::Upsert(row) => {
                    if let Some(run) = Run::parse(&row) {
                        self.window.upsert(run);
                    }
                }
                KeyedEvent::Remove(id) => {
                    self.window.remove(&id);
                }
                KeyedEvent::Meta(_) => {}
            }
        }
        self.runs = self.window.rows().iter().rev().cloned().collect();
        self.runs_ready = true;
    }

    /// Applies what the session stream changed. A session of a run the window
    /// does not reach is left out, like its run.
    fn apply_sessions(&mut self, changes: Vec<KeyedEvent>) {
        for change in changes {
            match change {
                KeyedEvent::Snapshot { rows, .. } => {
                    let next: Vec<TaskSession> =
                        rows.iter().filter_map(TaskSession::parse).collect();
                    // Sessions of runs read by pages stay: the snapshot only
                    // covers the window it opens with.
                    let kept: Vec<TaskSession> = self
                        .sessions
                        .iter()
                        .filter(|held| {
                            !next.iter().any(|session| session.id == held.id)
                                && held
                                    .run_id
                                    .as_ref()
                                    .is_some_and(|run| self.runs.iter().any(|r| &r.id == run))
                        })
                        .cloned()
                        .collect();
                    self.sessions = next;
                    self.sessions.extend(kept);
                }
                KeyedEvent::Upsert(row) => {
                    let Some(session) = TaskSession::parse(&row) else {
                        continue;
                    };
                    if let Some(held) = self.sessions.iter_mut().find(|s| s.id == session.id) {
                        *held = session;
                    } else if session.created_at.is_some_and(|at| self.window.reaches(at))
                        || session
                            .run_id
                            .as_ref()
                            .is_none_or(|run| self.runs.iter().any(|r| &r.id == run))
                    {
                        self.sessions.push(session);
                    }
                }
                KeyedEvent::Remove(id) => self.sessions.retain(|s| s.id != id),
                KeyedEvent::Meta(_) => {}
            }
        }
        self.sessions_ready = true;
    }

    /// Adds a page of runs read just older than the window, with their prompts.
    fn apply_older_page(&mut self, page: TurnsPage) {
        let runs = page.runs.iter().filter_map(Run::parse).collect();
        self.window.extend_older(runs, page.has_older);
        self.runs = self.window.rows().iter().rev().cloned().collect();
        for session in page.sessions.iter().filter_map(TaskSession::parse) {
            match self.sessions.iter_mut().find(|s| s.id == session.id) {
                Some(held) => *held = session,
                None => self.sessions.push(session),
            }
        }
    }

    /// The newest finished runs within the history limit, and every active one.
    fn history_window(&self) -> HashSet<String> {
        let finished: Vec<&Run> = self.runs.iter().filter(|r| !r.is_active()).collect();
        let skip = finished.len().saturating_sub(self.history_limit);
        self.runs
            .iter()
            .filter(|r| r.is_active())
            .chain(finished.into_iter().skip(skip))
            .map(|r| r.id.clone())
            .collect()
    }

    /// The runs shown: the history window and every run loaded since the session
    /// was opened, so a turn that ends never takes an older one from the reader.
    fn shown_runs(&self) -> Vec<Run> {
        let window = self.history_window();
        self.runs
            .iter()
            .filter(|r| window.contains(&r.id) || self.logs.contains_key(&r.id))
            .cloned()
            .collect()
    }

    /// A finished run whose history the reader can ask for: not read to its end,
    /// nor being read without being asked for.
    fn is_unloaded(&self, run: &Run) -> bool {
        if run.is_active() || self.logs.get(&run.id).is_some_and(RunLog::is_finished) {
            return false;
        }
        matches!(self.reading.get(&run.id), None | Some(Reading::Requested))
    }

    fn history(&self) -> History {
        if self.history_settled && !self.failed_runs.is_empty() {
            return History::Failed(LOAD_FAILED.to_owned());
        }
        if let Some(error) = self
            .document_errors
            .get(RUNS_STREAM)
            .or_else(|| self.document_errors.get(SESSIONS_STREAM))
        {
            return History::Failed(error.clone());
        }
        if self.history_settled {
            History::Loaded
        } else {
            History::Loading
        }
    }

    /// The conversation as it stands.
    fn snapshot(&mut self, session_id: &str) -> SessionConversation {
        let shown = self.shown_runs();
        let sessions = &self.sessions;
        self.live_run = wire::live_run(&self.runs, &self.logs, self.live_run.as_deref());
        let mut entries = Vec::new();
        let mut loaded_runs = HashSet::new();
        // A finished run is shown with its history, prompt and all, once that is loaded.
        for run in shown
            .iter()
            .filter(|r| r.is_active() || self.logs.contains_key(&r.id))
        {
            loaded_runs.insert(run.id.as_str());
            let prompt = sessions.iter().find(|s| {
                s.run_id.as_deref() == Some(run.id.as_str())
                    && s.prompt.as_deref().is_some_and(|p| !p.is_empty())
            });
            entries.extend(wire::run_entries(
                run,
                self.logs.get(&run.id),
                prompt,
                self.live_run.as_deref() == Some(run.id.as_str()),
            ));
        }
        let earlier_prompts: Vec<EarlierPrompt> = self
            .runs
            .iter()
            .filter(|r| {
                !loaded_runs.contains(r.id.as_str()) && !r.is_active() && !r.is_delegation_report()
            })
            .filter_map(|run| {
                let prompt = sessions.iter().find_map(|s| {
                    (s.run_id.as_deref() == Some(run.id.as_str()))
                        .then_some(s.prompt.as_deref())
                        .flatten()
                        .filter(|p| !p.is_empty())
                })?;
                Some(EarlierPrompt {
                    run_id: run.id.clone(),
                    prompt: prompt.to_owned(),
                })
            })
            .collect();
        self.history_settled = self.history_settled
            || self.runs_ready
                && self.sessions_ready
                && shown.iter().all(|r| {
                    r.is_active()
                        || self.logs.contains_key(&r.id)
                        || self.failed_runs.contains(&r.id)
                });
        let selected = wire::selected(&self.runs);
        let waiting =
            selected.and_then(|run| wire::pending_approval(self.logs.get(&run.id), &run.id));
        let approval_requested_at = waiting.as_ref().and_then(|w| w.requested_at);
        let approval_timeout_at = waiting.as_ref().and_then(|w| w.timeout_at);
        let pending_approval = waiting.map(|w| w.approval);
        SessionConversation {
            session_id: session_id.to_owned(),
            facts: self.facts.clone(),
            entries,
            is_loaded: self.runs_ready,
            history: self.history(),
            has_earlier_history: self.window.has_older()
                || self.runs.iter().any(|r| self.is_unloaded(r)),
            earlier_prompts,
            pending_approval,
            approval_requested_at,
            approval_timeout_at,
            queue: wire::queue(&self.queue_document),
            references: self.references.clone(),
            references_state: self.references_state,
            branch: BranchStatus {
                target_branch: self
                    .branch
                    .target_branch
                    .clone()
                    .or_else(|| selected.and_then(|r| r.target_branch.clone())),
                ..self.branch.clone()
            },
            uses_worktree: selected.is_none_or(|r| r.container_ref.is_some()),
            continuation: self.continuation.clone(),
            active_run: selected.map(|r| r.id.clone()),
            run_times: self
                .runs
                .iter()
                .filter_map(|run| Some((run.id.clone(), run.time()?)))
                .collect(),
        }
    }
}

struct Shared {
    session_id: String,
    client: Client,
    state: Mutex<FeedState>,
    sender: watch::Sender<SessionConversation>,
}

impl Shared {
    fn publish(&self) {
        let snapshot = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            state.snapshot(&self.session_id)
        };
        self.sender.send_if_modified(|current| {
            let changed = *current != snapshot;
            *current = snapshot;
            changed
        });
    }

    fn spawn(self: &Arc<Self>, task: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
        self.client.runtime().spawn(task).abort_handle()
    }

    fn params(&self, key: &'static str, value: &str) -> impl Fn() -> Value + Send + Sync + 'static {
        let value = value.to_owned();
        move || json!({ key: value })
    }

    fn subscribe(&self, stream: &str, key: &'static str, value: &str) -> Subscription {
        self.client.subscribe(stream, self.params(key, value))
    }

    /// One of the session's run streams, opening on its newest runs.
    fn subscribe_window(&self, stream: &str) -> Subscription {
        let session = self.session_id.clone();
        self.client.subscribe(
            stream,
            move || json!({ "task_id": session, "window": TURN_PAGE_SIZE }),
        )
    }
}

/// A page of a session's turns (`GET /rpc/tasks/:id/turns`).
#[derive(serde::Deserialize)]
struct TurnsPage {
    runs: Vec<Value>,
    sessions: Vec<Value>,
    has_older: bool,
}

/// Where a page of turns starts: at the newest run, just older than a run,
/// or at a run (`TurnPageStart` over the phone's run ids).
#[derive(Clone, Copy, Debug)]
enum TurnCursor<'a> {
    Newest,
    Before(&'a str),
    Through(&'a str),
}

/// Reads a page of `session`'s turns.
async fn read_turns(
    client: &Client,
    session: &str,
    start: TurnCursor<'_>,
    limit: usize,
) -> Option<TurnsPage> {
    let request =
        RawRequest::route(&routes::TASK_TURNS, &[session]).query("limit", limit.to_string());
    let request = match start {
        TurnCursor::Newest => request,
        TurnCursor::Before(run) => request.query("before", run),
        TurnCursor::Through(run) => request.query("through", run),
    };
    client
        .json::<TurnsPage>(request)
        .await
        .inspect_err(|error| tracing::warn!(session, ?start, %error, "turn page unavailable"))
        .ok()
}

/// Adds the page of runs just older than those held; false when it brought
/// none: there are none, it could not be read, or another read is under way.
async fn read_older_page(feed: &Weak<Shared>) -> bool {
    let Some(shared) = feed.upgrade() else {
        return false;
    };
    let floor = {
        let mut state = shared.state.lock().unwrap();
        let floor = state
            .window
            .has_older()
            .then(|| state.window.floor_id())
            .flatten()
            .filter(|_| !state.reading_older);
        state.reading_older |= floor.is_some();
        floor
    };
    let Some(floor) = floor else {
        return false;
    };
    shared.publish();
    let client = shared.client.clone();
    let session = shared.session_id.clone();
    drop(shared);
    let start = TurnCursor::Before(&floor);
    let read = read_turns(&client, &session, start, TURN_PAGE_SIZE).await;
    let Some(shared) = feed.upgrade() else {
        return false;
    };
    let grew = {
        let mut state = shared.state.lock().unwrap();
        state.reading_older = false;
        let held = state.runs.len();
        if let Some(read) = read {
            state.apply_older_page(read);
        }
        state.runs.len() > held
    };
    shared.publish();
    grew
}

/// One session's conversation, kept current while it is held. Dropping it
/// stops every stream once the pool and all screens release it.
#[derive(Clone)]
pub struct ConversationFeed {
    owner: Arc<FeedOwner>,
    shared: Arc<Shared>,
    receiver: watch::Receiver<SessionConversation>,
}

// Stream tasks may temporarily hold Shared themselves. Only feed handles
// keep this guard alive, so an outstanding read cannot delay cancellation.
struct FeedOwner {
    expires: Mutex<Instant>,
    shared: Arc<Shared>,
}

impl Drop for FeedOwner {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.closed = true;
        let tasks = std::mem::take(&mut state.tasks)
            .into_iter()
            .chain(std::mem::take(&mut state.branch_tasks))
            .chain(state.run_tasks.drain().map(|(_, task)| task));
        for task in tasks {
            task.abort();
        }
    }
}

impl Drop for ConversationFeed {
    fn drop(&mut self) {
        // A long reading session gets the full idle interval after Back.
        self.touch();
    }
}

impl ConversationFeed {
    fn touch(&self) {
        *self.owner.expires.lock().unwrap() = Instant::now() + WARM_TTL;
    }

    fn expires(&self) -> Instant {
        *self.owner.expires.lock().unwrap()
    }

    fn start(client: Client, session_id: String) -> Self {
        let (sender, receiver) = watch::channel(SessionConversation::new(session_id.clone()));
        let shared = Arc::new(Shared {
            session_id: session_id.clone(),
            client,
            state: Mutex::new(FeedState::new()),
            sender,
        });
        let weak = Arc::downgrade(&shared);
        let tasks = vec![
            shared.spawn(follow_document(
                weak.clone(),
                RUNS_STREAM,
                || KeyedPatchReader::new("task_runs", Some(RUN_WINDOW_PATH)),
                FeedState::apply_runs,
            )),
            shared.spawn(follow_document(
                weak.clone(),
                SESSIONS_STREAM,
                || KeyedPatchReader::new("task_sessions", None),
                FeedState::apply_sessions,
            )),
            shared.spawn(follow_queue(weak.clone())),
            shared.spawn(load_facts(weak.clone())),
        ];
        shared.state.lock().unwrap().tasks = tasks;
        Self {
            owner: Arc::new(FeedOwner {
                expires: Mutex::new(Instant::now() + WARM_TTL),
                shared: shared.clone(),
            }),
            shared,
            receiver,
        }
    }

    /// The conversation now.
    pub fn current(&self) -> SessionConversation {
        self.receiver.borrow().clone()
    }

    /// Waits for the next change; false once the feed has stopped. Needs no
    /// timer, so any executor may await it.
    pub async fn changed(&mut self) -> bool {
        self.receiver.changed().await.is_ok()
    }

    /// A receiver of the conversation that any executor can await.
    pub fn receiver(&self) -> watch::Receiver<SessionConversation> {
        self.receiver.clone()
    }

    /// Loads the newest page of finished runs that are not loaded: the ones that
    /// failed and those before the window, which widens to hold them. When every
    /// run held is loaded and older ones exist, a page of them is read first.
    /// Resolves once each of them arrived or failed.
    pub fn load_earlier_history(&self) -> impl Future<Output = ()> + 'static {
        let weak = Arc::downgrade(&self.shared);
        let mut changes = self.receiver.clone();
        async move {
            let mut page = match weak.upgrade() {
                Some(shared) => reveal_earlier(&shared),
                None => return,
            };
            if page.is_empty() && read_older_page(&weak).await {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                page = reveal_earlier(&shared);
                follow_runs(&shared);
                shared.publish();
            }
            // Done once no run of the page is still being read.
            loop {
                let pending = match weak.upgrade() {
                    Some(shared) => {
                        let state = shared.state.lock().unwrap();
                        page.iter().any(|id| state.reading.contains_key(id))
                    }
                    None => false,
                };
                if !pending || changes.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    /// Loads finished runs back through `target_run_id` so jumping to that
    /// turn reveals it directly. A run older than the ones held is reached a
    /// page at a time.
    pub fn load_history_through(&self, target_run_id: &str) -> impl Future<Output = ()> + 'static {
        let target = target_run_id.to_owned();
        let mut revealed = reveal_through(&self.shared, &target);
        let weak = Arc::downgrade(&self.shared);
        let mut changes = self.receiver.clone();
        async move {
            let page = loop {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                // Read before looking for the run: what arrives after is looked at next.
                let ready = shared.state.lock().unwrap().runs_ready;
                revealed = revealed.or_else(|| reveal_through(&shared, &target));
                drop(shared);
                if let Some(page) = revealed {
                    break page;
                }
                let advanced = if ready {
                    read_older_page(&weak).await
                } else {
                    changes.changed().await.is_ok()
                };
                if !advanced {
                    return;
                }
            };
            if page.is_empty() {
                return;
            }
            loop {
                let pending = match weak.upgrade() {
                    Some(shared) => {
                        let state = shared.state.lock().unwrap();
                        page.iter().any(|id| state.reading.contains_key(id))
                    }
                    None => false,
                };
                if !pending || changes.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    /// Reads the session's references again, as opening the Refs sheet does.
    pub fn reload_references(&self) {
        let task = self
            .shared
            .spawn(load_references(Arc::downgrade(&self.shared)));
        self.shared.state.lock().unwrap().tasks.push(task);
    }

    /// Reads the selected run's branch again (after a conflict was aborted).
    pub fn reload_branch(&self) {
        let run = self.shared.state.lock().unwrap().branch_run.clone();
        if let Some(run) = run {
            let weak = Arc::downgrade(&self.shared);
            let task = self
                .shared
                .spawn(async move { load_branch(&weak, &run).await });
            self.shared.state.lock().unwrap().tasks.push(task);
        }
    }

    /// Reads the session's facts again (title, branch, whether a turn runs).
    pub fn reload_facts(&self) {
        let task = self.shared.spawn(load_facts(Arc::downgrade(&self.shared)));
        self.shared.state.lock().unwrap().tasks.push(task);
    }
}

/// How one subscription ended.
enum StreamEnd {
    /// The server ended the stream.
    Ended,
    /// The stream broke off, or fell silent past its deadline.
    Failed,
    /// The link ended for good, or the feed is gone.
    Gone,
}

/// Follows one of the collections the history is made from, row by row. A
/// failure is said until data flows again; a stream that never answers is
/// one, and is subscribed again.
async fn follow_document(
    feed: Weak<Shared>,
    stream: &'static str,
    reader: fn() -> KeyedPatchReader,
    apply: fn(&mut FeedState, Vec<KeyedEvent>),
) {
    loop {
        let Some(mut subscription) = feed.upgrade().map(|shared| shared.subscribe_window(stream))
        else {
            return;
        };
        // Each subscription opens with its own snapshot.
        let mut reader = reader();
        let mut started = false;
        let mut deadline = Some(Instant::now() + FIRST_MESSAGE_LIMIT);
        let end = loop {
            let next = match deadline {
                Some(at) => match tokio::time::timeout_at(at, subscription.next()).await {
                    Ok(next) => next,
                    Err(_) => {
                        let error = if started {
                            "Stream stalled: no data received"
                        } else {
                            "Stream connect timed out"
                        };
                        say(&feed, stream, error);
                        break StreamEnd::Failed;
                    }
                },
                None => subscription.next().await,
            };
            let Some(shared) = feed.upgrade() else {
                return;
            };
            match next {
                None => break StreamEnd::Ended,
                Some(Err(error)) if gone(&error) => break StreamEnd::Gone,
                Some(Err(_)) => {
                    say(&feed, stream, "Connection failed");
                    break StreamEnd::Failed;
                }
                Some(Ok(StreamEvent::Started)) => {
                    started = true;
                    deadline = Some(Instant::now() + FIRST_MESSAGE_LIMIT);
                }
                Some(Ok(StreamEvent::Message(message))) => {
                    deadline = None;
                    match stream_frame(message) {
                        StreamFrame::Error(error) => say(&feed, stream, &error),
                        StreamFrame::JsonPatch(patch) => {
                            let changes = reader.read(patch);
                            {
                                let mut state = shared.state.lock().unwrap();
                                state.document_errors.remove(stream);
                                apply(&mut state, changes);
                            }
                            if stream == RUNS_STREAM {
                                follow_runs(&shared);
                            }
                            shared.publish();
                        }
                        _ => {}
                    }
                }
            }
        };
        match end {
            StreamEnd::Gone => return,
            StreamEnd::Ended | StreamEnd::Failed => {}
        }
        drop(subscription);
        tokio::time::sleep(RESUBSCRIBE_DELAY).await;
    }
}

/// The link ended for good: nothing more will arrive on it.
fn gone(error: &LinkError) -> bool {
    matches!(
        error,
        LinkError::Stopped | LinkError::AuthFailed | LinkError::IncompatibleApi
    )
}

fn say(feed: &Weak<Shared>, stream: &'static str, error: &str) {
    if let Some(shared) = feed.upgrade() {
        shared
            .state
            .lock()
            .unwrap()
            .document_errors
            .insert(stream, error.to_owned());
        shared.publish();
    }
}

/// Follows the session's queue; a reconnection starts it over from the snapshot.
async fn follow_queue(feed: Weak<Shared>) {
    loop {
        let Some(mut subscription) = feed
            .upgrade()
            .map(|shared| shared.subscribe(QUEUE_STREAM, "task_id", &shared.session_id))
        else {
            return;
        };
        loop {
            let next = subscription.next().await;
            let Some(shared) = feed.upgrade() else {
                return;
            };
            match next {
                Some(Ok(StreamEvent::Message(message))) => {
                    if let StreamFrame::JsonPatch(patch) = stream_frame(message) {
                        let mut state = shared.state.lock().unwrap();
                        if let Err(error) = state.queue_document.apply(&patch) {
                            tracing::error!(%error, "queue patch not applied");
                        }
                    }
                    shared.publish();
                }
                Some(Ok(StreamEvent::Started)) => {}
                Some(Err(error)) if gone(&error) => return,
                None | Some(Err(_)) => break,
            }
        }
        drop(subscription);
        tokio::time::sleep(RESUBSCRIBE_DELAY).await;
    }
}

/// Picks the newest finished runs that are not loaded (the ones that failed
/// and those before the shown history, which widens to hold them), marks them
/// asked for and starts reading them. Their ids; empty when every run held is
/// loaded.
fn reveal_earlier(shared: &Arc<Shared>) -> Vec<String> {
    let page = {
        let mut state = shared.state.lock().unwrap();
        let finished: Vec<Run> = state
            .runs
            .iter()
            .filter(|r| !r.is_active())
            .cloned()
            .collect();
        let candidates: Vec<&Run> = finished
            .iter()
            .filter(|r| state.is_unloaded(r) && !state.reading.contains_key(&r.id))
            .collect();
        let page: Vec<String> = candidates
            .iter()
            .skip(candidates.len().saturating_sub(wire::HISTORY_PAGE))
            .map(|r| r.id.clone())
            .collect();
        if let Some(first) = page.first() {
            let index = finished.iter().position(|r| &r.id == first).unwrap_or(0);
            state.history_limit = state.history_limit.max(finished.len() - index);
            for id in &page {
                state.reading.insert(id.clone(), Reading::Requested);
                if let Some(task) = state.run_tasks.remove(id) {
                    task.abort();
                }
            }
        }
        page
    };
    if !page.is_empty() {
        follow_runs(shared);
        shared.publish();
    }
    page
}

/// Widens the history window to include `target_run_id` and starts loading every
/// unloaded finished run from `target_run_id` forward. None while that run is
/// not held; an active one is shown already.
fn reveal_through(shared: &Arc<Shared>, target_run_id: &str) -> Option<Vec<String>> {
    let page = {
        let mut state = shared.state.lock().unwrap();
        let finished: Vec<Run> = state
            .runs
            .iter()
            .filter(|r| !r.is_active())
            .cloned()
            .collect();
        let Some(index) = finished.iter().position(|r| r.id == target_run_id) else {
            let held = state.runs.iter().any(|r| r.id == target_run_id);
            return held.then(Vec::new);
        };
        state.history_limit = state.history_limit.max(finished.len() - index);
        let page: Vec<String> = finished[index..]
            .iter()
            .filter(|r| state.is_unloaded(r) && !state.reading.contains_key(&r.id))
            .map(|r| r.id.clone())
            .collect();
        for id in &page {
            state.reading.insert(id.clone(), Reading::Requested);
            if let Some(task) = state.run_tasks.remove(id) {
                task.abort();
            }
        }
        page
    };
    if !page.is_empty() {
        follow_runs(shared);
        shared.publish();
    }
    Some(page)
}

/// Follows the logs of active runs and loads those of finished ones as they
/// come to be shown, releases those of runs that are no longer shown (their
/// logs too), and follows the selected run's branch and the session's facts.
fn follow_runs(shared: &Arc<Shared>) {
    let mut state = shared.state.lock().unwrap();
    if state.closed {
        return;
    }
    let shown = state.shown_runs();
    let shown_ids: HashSet<String> = shown.iter().map(|r| r.id.clone()).collect();
    let gone: Vec<String> = state
        .run_tasks
        .keys()
        .filter(|id| !shown_ids.contains(*id))
        .cloned()
        .collect();
    for id in gone {
        if let Some(task) = state.run_tasks.remove(&id) {
            task.abort();
        }
        state.reading.remove(&id);
    }
    state.failed_runs.retain(|id| shown_ids.contains(id));
    state.logs.retain(|id, _| shown_ids.contains(id));
    let weak = Arc::downgrade(shared);
    for run in shown {
        if state.run_tasks.contains_key(&run.id) {
            continue;
        }
        if run.is_active() {
            // Shown from now on, and not taken back when the run ends before its log says anything.
            state.logs.entry(run.id.clone()).or_default();
            state.reading.insert(run.id.clone(), Reading::Live);
        } else {
            state
                .reading
                .entry(run.id.clone())
                .or_insert(Reading::Shown);
        }
        let feed = weak.clone();
        let run_id = run.id.clone();
        let active = run.is_active();
        let task = shared.spawn(async move {
            if active {
                follow_log(&feed, &run_id).await;
                if !feed
                    .upgrade()
                    .is_some_and(|s| continues_as_history(&s, &run_id))
                {
                    return;
                }
            }
            load_history(&feed, &run_id).await;
        });
        state.run_tasks.insert(run.id.clone(), task);
    }

    // The selected run's branch.
    let selected = wire::selected(&state.runs).cloned();
    if let Some(run) = selected.filter(|r| state.branch_run.as_ref() != Some(&r.id)) {
        for task in state.branch_tasks.drain(..) {
            task.abort();
        }
        state.branch_run = Some(run.id.clone());
        state.branch = BranchStatus::default();
        state.branch_tasks = vec![shared.spawn(follow_branch(weak.clone(), run.id.clone()))];
    }

    // The facts change with each run's status; the references with each new run.
    let key: Vec<(String, String)> = state
        .runs
        .iter()
        .map(|r| (r.id.clone(), r.status.clone()))
        .collect();
    let mut spawned = Vec::new();
    if key != state.facts_key {
        state.facts_key = key;
        spawned.push(shared.spawn(load_facts(weak.clone())));
    }
    if state.references_run_count != Some(state.runs.len()) {
        state.references_run_count = Some(state.runs.len());
        spawned.push(shared.spawn(load_references(weak)));
    }
    state.tasks.extend(spawned);
}

/// Streams a live run's log to its `finished` marker. A stream that ends
/// without one (or returns an empty replay while the run is still starting up
/// before its executor process attaches a live log stream) is subscribed again
/// while the run is active; a run that has ended meanwhile is left to be read
/// as history.
async fn follow_log(feed: &Weak<Shared>, run_id: &str) {
    loop {
        let Some(mut subscription) = feed
            .upgrade()
            .map(|shared| shared.subscribe(LOG_STREAM, "id", run_id))
        else {
            return;
        };
        let mut saw_patch = false;
        let mut empty_active_replay = false;
        loop {
            let next = subscription.next().await;
            let Some(shared) = feed.upgrade() else {
                return;
            };
            match next {
                Some(Ok(StreamEvent::Started)) => {
                    let mut state = shared.state.lock().unwrap();
                    state
                        .logs
                        .entry(run_id.to_owned())
                        .or_default()
                        .replay_starts();
                }
                Some(Ok(StreamEvent::Message(message))) => {
                    let ended = {
                        let mut state = shared.state.lock().unwrap();
                        match stream_frame(message) {
                            StreamFrame::JsonPatch(patch) => {
                                saw_patch = true;
                                state
                                    .logs
                                    .entry(run_id.to_owned())
                                    .or_default()
                                    .apply(&patch);
                                false
                            }
                            StreamFrame::Finished => {
                                let still_active =
                                    state.runs.iter().any(|r| r.id == run_id && r.is_active());
                                let has_entries = state
                                    .logs
                                    .get(run_id)
                                    .is_some_and(|l| !l.entries.is_empty());
                                if still_active && !saw_patch && !has_entries {
                                    empty_active_replay = true;
                                    false
                                } else {
                                    state.logs.entry(run_id.to_owned()).or_default().finish();
                                    true
                                }
                            }
                            StreamFrame::Error(error) => {
                                tracing::error!(run_id, %error, "run log failed");
                                continue;
                            }
                            _ => continue,
                        }
                    };
                    shared.publish();
                    if ended {
                        return;
                    }
                    if empty_active_replay {
                        break;
                    }
                }
                Some(Err(error)) if gone(&error) => return,
                None | Some(Err(_)) => break,
            }
        }
        drop(subscription);
        let still_active = feed.upgrade().is_some_and(|shared| {
            let mut state = shared.state.lock().unwrap();
            let active = state.runs.iter().any(|r| r.id == run_id && r.is_active());
            if !active && empty_active_replay {
                state.logs.entry(run_id.to_owned()).or_default().finish();
            }
            active
        });
        if !still_active {
            if empty_active_replay {
                if let Some(shared) = feed.upgrade() {
                    shared.publish();
                }
            }
            return;
        }
        tokio::time::sleep(if empty_active_replay {
            Duration::from_millis(300)
        } else {
            RESUBSCRIBE_DELAY
        })
        .await;
    }
}

/// The following of a live log ended: whether its run has ended too, with the
/// log not read to its end.
fn continues_as_history(shared: &Shared, run_id: &str) -> bool {
    let mut state = shared.state.lock().unwrap();
    if !state.run_tasks.contains_key(run_id) {
        return false;
    }
    let continues = !state.logs.get(run_id).is_some_and(RunLog::is_finished)
        && state.runs.iter().any(|r| r.id == run_id && !r.is_active());
    if continues {
        state.reading.insert(run_id.to_owned(), Reading::Shown);
    } else {
        state.reading.remove(run_id);
    }
    continues
}

/// Loads a finished run's history, trying an incomplete replay again after each
/// backoff. What a replay brings is shown once it is complete, all at once:
/// until then, and when none completes, what is already loaded stays.
async fn load_history(feed: &Weak<Shared>, run_id: &str) {
    for wait in REPLAY_BACKOFF.iter().map(Some).chain([None]) {
        let Some((log, complete)) = replay(feed, run_id).await else {
            return;
        };
        if complete {
            return settle(feed, run_id, Some(log));
        }
        match wait {
            Some(wait) => tokio::time::sleep(*wait).await,
            None => break,
        }
    }
    settle(feed, run_id, None);
}

/// A finished run's log and whether it is complete: the server ended it, by its
/// `finished` marker or by ending the stream. A replay that fell silent, broke
/// off or reported an error may be partial. None once the feed is gone.
async fn replay(feed: &Weak<Shared>, run_id: &str) -> Option<(RunLog, bool)> {
    let subscription = feed
        .upgrade()
        .map(|shared| shared.subscribe(LOG_STREAM, "id", run_id))?;
    replay_from(subscription, run_id).await
}

/// Reads one run's log from `subscription` to its end (see `replay`).
async fn replay_from(mut subscription: Subscription, run_id: &str) -> Option<(RunLog, bool)> {
    let mut log = RunLog::default();
    loop {
        let next = match tokio::time::timeout(REPLAY_IDLE_LIMIT, subscription.next()).await {
            Ok(next) => next,
            Err(_) => return Some((log, false)),
        };
        match next {
            Some(Ok(StreamEvent::Started)) => log = RunLog::default(),
            Some(Ok(StreamEvent::Message(message))) => match stream_frame(message) {
                StreamFrame::JsonPatch(patch) => log.apply(&patch),
                StreamFrame::Finished => {
                    log.finish();
                    return Some((log, true));
                }
                StreamFrame::Error(error) => {
                    tracing::error!(run_id, %error, "replay failed");
                    return Some((log, false));
                }
                _ => {}
            },
            None => return Some((log, true)),
            Some(Err(error)) if gone(&error) => return None,
            Some(Err(_)) => return Some((log, false)),
        }
    }
}

/// A load ended: with the run's whole log, or with none.
fn settle(feed: &Weak<Shared>, run_id: &str, log: Option<RunLog>) {
    let Some(shared) = feed.upgrade() else {
        return;
    };
    {
        let mut state = shared.state.lock().unwrap();
        if !state.run_tasks.contains_key(run_id) {
            return;
        }
        state.reading.remove(run_id);
        match log {
            Some(mut log) => {
                // An empty replay erases no turn (shouldReplaceLiveEntriesWithReplay).
                if log.entries.is_empty() {
                    if let Some(shown) = state.logs.get(run_id) {
                        log = shown.clone();
                    }
                }
                log.finish();
                state.logs.insert(run_id.to_owned(), log);
                state.failed_runs.remove(run_id);
            }
            None if !state.logs.get(run_id).is_some_and(RunLog::is_finished) => {
                state.failed_runs.insert(run_id.to_owned());
                // Its log ended without saying so: it is no longer at work.
                if state.live_run.as_deref() == Some(run_id) {
                    state.live_run = None;
                }
            }
            None => {}
        }
    }
    shared.publish();
}

/// The selected run's branch numbers, read again on each repo event.
async fn follow_branch(feed: Weak<Shared>, run_id: String) {
    let Some(mut events) = feed
        .upgrade()
        .map(|shared| shared.subscribe(REPO_EVENTS_STREAM, "id", &run_id))
    else {
        return;
    };
    loop {
        load_branch(&feed, &run_id).await;
        // Each event (and each start over a new connection) reads the branch again.
        match events.next().await {
            Some(Ok(_)) => {}
            Some(Err(error)) if gone(&error) => return,
            None | Some(Err(_)) => {
                tokio::time::sleep(RESUBSCRIBE_DELAY).await;
                let Some(shared) = feed.upgrade() else {
                    return;
                };
                events = shared.subscribe(REPO_EVENTS_STREAM, "id", &run_id);
            }
        }
    }
}

async fn load_branch(feed: &Weak<Shared>, run_id: &str) {
    let Some(shared) = feed.upgrade() else {
        return;
    };
    let status = shared
        .client
        .json::<Value>(RawRequest::route(&routes::RUN_BRANCH_STATUS, &[run_id]));
    let diff = shared
        .client
        .route(&SESSION_DIFF, &[&shared.session_id], &[], None);
    drop(shared);
    let (status, diff) = futures::join!(status, diff);
    let Some(shared) = feed.upgrade() else {
        return;
    };
    {
        let mut state = shared.state.lock().unwrap();
        if state.branch_run.as_deref() != Some(run_id) {
            return;
        }
        let mut branch = BranchStatus::default();
        if let Ok(status) = &status {
            branch.commits_behind = status
                .get("commits_behind")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            branch.target_branch = status
                .get("target_branch")
                .and_then(Value::as_str)
                .map(str::to_owned);
            branch.conflict = Conflict::of_branch_status(status);
        }
        if let Ok(diff) = &diff {
            branch.additions = diff.files.iter().map(|f| f.additions).sum();
            branch.deletions = diff.files.iter().map(|f| f.deletions).sum();
            branch.target_branch = branch.target_branch.or(Some(diff.target_branch.clone()));
        }
        state.branch = branch;
    }
    shared.publish();
}

fn facts(view: &SessionView) -> SessionFacts {
    SessionFacts {
        title: view.title.clone(),
        project_id: view.project.id.to_string(),
        branch: view.branch.clone(),
        worktree: view.worktree.clone(),
        is_running: view.state != SessionState::Idle,
        awaiting_input: view.state == SessionState::AwaitingInput,
        status: view.status.clone(),
    }
}

async fn load_facts(feed: Weak<Shared>) {
    let Some(shared) = feed.upgrade() else {
        return;
    };
    let call = shared
        .client
        .route(&SESSION, &[&shared.session_id], &[], None);
    drop(shared);
    let Ok(view) = call.await else {
        return;
    };
    if let Some(shared) = feed.upgrade() {
        shared.state.lock().unwrap().facts = Some(facts(&view));
        shared.publish();
    }
}

/// One row per counterpart session with its strongest relation, then the
/// paths. A session that cannot be read is left out.
async fn load_references(feed: Weak<Shared>) {
    let Some(shared) = feed.upgrade() else {
        return;
    };
    let id = shared.session_id.clone();
    let client = shared.client.clone();
    drop(shared);
    let edges = |route| {
        client.json::<TaskContextRefsEnvelope>(
            RawRequest::route(route, &[&id]).query("per", "counterpart"),
        )
    };
    let (outgoing, incoming) = futures::join!(
        edges(&routes::TASK_CONTEXT_REFS),
        edges(&routes::TASK_REFERENCED_BY)
    );
    let (Ok(outgoing), Ok(incoming)) = (outgoing, incoming) else {
        if let Some(shared) = feed.upgrade() {
            shared.state.lock().unwrap().references_state = ReferencesState::Failed;
            shared.publish();
        }
        return;
    };
    let counterparts = relations::counterparts(&id, &outgoing.refs, &incoming.refs);
    let views: HashMap<String, SessionView> = join_all(counterparts.into_iter().map(|other| {
        let view = client.route(&SESSION, &[other.as_str()], &[], None);
        async move { Some((other, view.await.ok()?)) }
    }))
    .await
    .into_iter()
    .flatten()
    .collect();
    let parent_of = |other: &str| Some(views.get(other)?.parent.as_ref()?.id.to_string());
    let mut references: Vec<Reference> =
        relations::related(&id, &outgoing.refs, &incoming.refs, parent_of)
            .into_iter()
            .filter_map(|row| {
                let view = views.get(&row.session_id)?;
                Some(Reference::Session {
                    session: referenced(row.session_id, view),
                    relation: row.relation,
                    since: row.since,
                    fork: row.fork,
                })
            })
            .collect();
    references.extend(relations::paths(&outgoing.refs));
    let origin = outgoing.refs.into_iter().find(|edge| edge.kind == "fork");
    if let Some(shared) = feed.upgrade() {
        {
            let mut state = shared.state.lock().unwrap();
            state.references = references;
            state.references_state = ReferencesState::Loaded;
            if !state.origin_asked {
                state.origin_asked = true;
                if let Some(edge) = origin {
                    let task = shared.spawn(load_origin(Arc::downgrade(&shared), edge));
                    state.tasks.push(task);
                }
            }
        }
        shared.publish();
    }
}

fn referenced(id: String, view: &SessionView) -> ReferencedSession {
    let facts = facts(view);
    ReferencedSession {
        id,
        title: facts.title,
        is_running: facts.is_running,
        awaiting_input: facts.awaiting_input,
        status: facts.status,
        agent: view.agent.clone(),
        updated_at: view.updated_at,
        turn_started: view.turn.as_ref().map(|turn| turn.started_at),
    }
}

/// The turn the session branched off after, and what it was copied with
/// (conversation-fork-origin.tsx): the source's runs up to that turn, replayed.
async fn load_origin(feed: Weak<Shared>, edge: TaskContextRef) {
    let Some(client) = feed.upgrade().map(|shared| shared.client.clone()) else {
        return;
    };
    let Some(source) = edge.target_task_id.map(|id| id.to_string()) else {
        return;
    };
    let fork = relations::fork_point(&edge);
    let anchor = fork.as_ref().map(|fork| fork.run_id.as_str());
    let native = edge.mode == "native";
    // A page reading back through the anchor ends with it.
    let page = read_turns(
        &client,
        &source,
        anchor.map_or(TurnCursor::Newest, TurnCursor::Through),
        if native {
            ContinuationOrigin::MAX_INLINED_RUNS
        } else {
            1
        },
    )
    .await;
    let (runs, sessions) = page
        .map(|page| (page.runs, page.sessions))
        .unwrap_or_default();
    let mut runs: Vec<Run> = runs.iter().filter_map(Run::parse).collect();
    runs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    let turn_ended = runs
        .iter()
        .find(|run| Some(run.id.as_str()) == anchor)
        .and_then(|run| run.completed_at);
    let turn_prompt = sessions
        .iter()
        .filter_map(TaskSession::parse)
        .find(|session| {
            session
                .run_id
                .as_deref()
                .is_some_and(|run| Some(run) == anchor)
        })
        .and_then(|session| session.prompt);
    let mut inherited = Vec::new();
    if native {
        let ids: Vec<String> = runs.iter().map(|r| r.id.clone()).collect();
        for id in ContinuationOrigin::inlined_runs(&ids, anchor) {
            let run = runs.iter().find(|r| r.id == id).expect("an inlined run");
            let subscription = client.subscribe(LOG_STREAM, {
                let id = id.clone();
                move || json!({ "id": id })
            });
            // Shown for reading only: a partial replay is better than a gap.
            let log = replay_from(subscription, &id).await.map(|(log, _)| log);
            inherited.extend(wire::run_entries(run, log.as_ref(), None, false));
        }
    }
    if let Some(shared) = feed.upgrade() {
        shared.state.lock().unwrap().continuation = Some(ContinuationOrigin {
            point: BranchPoint {
                source_session_id: source,
                source_title: edge.label.clone(),
                fork,
                turn_prompt,
                turn_ended,
                copied: native,
            },
            inherited,
        });
        shared.publish();
    }
}

#[cfg(test)]
mod tests;
