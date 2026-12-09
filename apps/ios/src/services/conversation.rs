//! One session's conversation over the link (SwiftUI app:
//! ChroServices/ConversationLiveFeed.swift and ConversationLiveService.swift).
//!
//! A `ConversationFeed` follows the streams the desktop's session view reads:
//! the runs, their task sessions (each turn's prompt), the queue, each shown
//! run's log (entries and approvals), and for the selected run its branch.
//! Live runs stream; finished runs are replayed as they come to be shown,
//! three at a time ("Load earlier history"). The session's own facts, its
//! references and the actions (send, stop, answer) use the operator API.
pub mod cloud_result;
pub mod images;
pub mod links;
pub mod model;
pub mod web;
pub mod wire;

pub use model::*;

use super::checkout::PanelCalls;
use super::Client;
use crate::api::ApiError;
use futures::future::join_all;
use mobile_link::client::{HttpMethod, LinkError, RawRequest, StreamEvent, Subscription};
use serde_json::{json, Value};
use server_contract::operator::{
    api::{MessageAccepted, Refs, SendMessage, SessionState, SessionView, UpdateSession, WhenBusy},
    routes::{
        APPROVAL_RESPOND, SESSION, SESSION_CANCEL, SESSION_DIFF, SESSION_REFS, SESSION_SEND,
        SESSION_UNQUEUE, SESSION_UPDATE,
    },
    ErrorCode,
};
use server_contract::{ForkRequest, ForkWorkspace};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use wire::{LogMessage, Run, RunLog, StreamMessage};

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

/// The conversation routes of one desktop.
#[derive(Clone)]
pub struct ConversationService {
    client: Client,
    calls: PanelCalls,
}

impl ConversationService {
    pub fn new(client: Client) -> Self {
        Self {
            calls: PanelCalls::new(client.clone()),
            client,
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Starts following `session_id`'s conversation; it stops when the feed is dropped.
    pub fn open(&self, session_id: &str) -> ConversationFeed {
        ConversationFeed::start(self.client.clone(), session_id.to_owned())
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
        let request = ForkRequest {
            workspace: (!is_scratch).then_some(ForkWorkspace::Same),
        };
        let body = serde_json::to_value(request).expect("a fork request encodes");
        let calls = self.calls.clone();
        let run_id = run_id.to_owned();
        let task = self.client.runtime().spawn(async move {
            calls
                .json::<Value>(
                    HttpMethod::Post,
                    &["rpc", "task-runs", run_id.as_str(), "fork"],
                    &[],
                    Some(body),
                )
                .await
        });
        async move {
            let unreadable =
                || ApiError::new(ErrorCode::Internal, "Could not continue in a new session");
            let forked = task
                .await
                .expect("link tasks do not panic")
                .map_err(|_| unreadable())?;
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
            HttpMethod::Patch,
            &["rpc", "tasks", session_id, "queue", item_id],
            Some(json!({ "prompt": prompt })),
        )
    }

    /// Puts a waiting message at `index`: `PUT /rpc/tasks/:id/queue {item_ids}`, the whole order.
    pub fn move_queued(
        &self,
        session_id: &str,
        order: &[String],
        item_id: &str,
        index: usize,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let mut ids: Vec<String> = order.iter().filter(|id| *id != item_id).cloned().collect();
        ids.insert(index.min(ids.len()), item_id.to_owned());
        self.queue_call(
            HttpMethod::Put,
            &["rpc", "tasks", session_id, "queue"],
            Some(json!({ "item_ids": ids })),
        )
    }

    /// "Send now": stops the running turn and sends this message next.
    pub fn send_queued_now(
        &self,
        session_id: &str,
        item_id: &str,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        self.queue_call(
            HttpMethod::Post,
            &["rpc", "tasks", session_id, "queue", item_id, "send"],
            None,
        )
    }

    fn queue_call(
        &self,
        method: HttpMethod,
        segments: &[&str],
        body: Option<Value>,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        let calls = self.calls.clone();
        let segments: Vec<String> = segments.iter().map(|s| (*s).to_owned()).collect();
        let task = self
            .client
            .runtime()
            .spawn(async move { calls.send(method, &segments, &[], body).await.map(|_| ()) });
        async move { task.await.expect("link tasks do not panic") }
    }

    /// Aborts the rebase or merge the run's conflict stopped.
    pub fn abort_conflict(
        &self,
        run_id: &str,
    ) -> impl Future<Output = Result<(), ApiError>> + 'static {
        self.queue_call(
            HttpMethod::Post,
            &["rpc", "task-runs", run_id, "conflicts", "abort"],
            None,
        )
    }

    /// Resolves the conversation's path references (path links).
    pub fn path_links(&self, scope: links::LinkScope) -> links::PathLinks {
        links::PathLinks::new(self.client.clone(), scope)
    }

    /// The cloud result of `session_id` that waits for a choice.
    pub fn cloud_result(&self, session_id: &str) -> cloud_result::CloudResult {
        cloud_result::CloudResult::new(self.client.clone(), session_id.to_owned())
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
    runs_document: Value,
    /// `runs_document`'s runs, oldest first.
    runs: Vec<Run>,
    runs_ready: bool,
    sessions_ready: bool,
    sessions_document: Value,
    queue_document: Value,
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
    /// The fork edge's history has been asked for.
    origin_asked: bool,
    tasks: Vec<AbortHandle>,
    closed: bool,
}

impl FeedState {
    fn new() -> Self {
        Self {
            runs_document: wire::empty_document(),
            runs: Vec::new(),
            runs_ready: false,
            sessions_ready: false,
            sessions_document: wire::empty_document(),
            queue_document: wire::empty_document(),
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
        let sessions = wire::sessions(&self.sessions_document);
        self.live_run = wire::live_run(&self.runs, &self.logs, self.live_run.as_deref());
        let mut entries = Vec::new();
        // A finished run is shown with its history, prompt and all, once that is loaded.
        for run in shown
            .iter()
            .filter(|r| r.is_active() || self.logs.contains_key(&r.id))
        {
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
        self.history_settled = self.history_settled
            || self.runs_ready
                && self.sessions_ready
                && shown.iter().all(|r| {
                    r.is_active()
                        || self.logs.contains_key(&r.id)
                        || self.failed_runs.contains(&r.id)
                });
        let selected = wire::selected(&self.runs);
        SessionConversation {
            session_id: session_id.to_owned(),
            facts: self.facts.clone(),
            entries,
            is_loaded: self.runs_ready,
            history: self.history(),
            has_earlier_history: self.runs.iter().any(|r| self.is_unloaded(r)),
            pending_approval: selected
                .and_then(|run| wire::pending_approval(self.logs.get(&run.id), &run.id)),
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
}

/// One session's conversation, kept current while it is held. Dropping it
/// stops every stream it reads.
pub struct ConversationFeed {
    shared: Arc<Shared>,
    receiver: watch::Receiver<SessionConversation>,
}

impl Drop for ConversationFeed {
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

impl ConversationFeed {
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
            shared.spawn(follow_document(weak.clone(), RUNS_STREAM, |state, ops| {
                wire::apply_patch(&mut state.runs_document, ops)?;
                state.runs = wire::runs(&state.runs_document);
                state.runs_ready = true;
                Ok(())
            })),
            shared.spawn(follow_document(
                weak.clone(),
                SESSIONS_STREAM,
                |state, ops| {
                    wire::apply_patch(&mut state.sessions_document, ops)?;
                    state.sessions_ready = true;
                    Ok(())
                },
            )),
            shared.spawn(follow_queue(weak.clone())),
            shared.spawn(load_facts(weak.clone())),
        ];
        shared.state.lock().unwrap().tasks = tasks;
        Self { shared, receiver }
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
    /// failed and those before the window, which widens to hold them. Resolves
    /// once each of them arrived or failed.
    pub fn load_earlier_history(&self) -> impl Future<Output = ()> + 'static {
        let page = {
            let mut state = self.shared.state.lock().unwrap();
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
        follow_runs(&self.shared);
        self.shared.publish();
        let weak = Arc::downgrade(&self.shared);
        let mut changes = self.receiver.clone();
        async move {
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

/// Follows one of the documents the history is made from. A failure is said
/// until data flows again; a stream that never answers is one, and is
/// subscribed again.
async fn follow_document(
    feed: Weak<Shared>,
    stream: &'static str,
    apply: fn(&mut FeedState, &[Value]) -> Result<(), String>,
) {
    loop {
        let Some(mut subscription) = feed
            .upgrade()
            .map(|shared| shared.subscribe(stream, "task_id", &shared.session_id))
        else {
            return;
        };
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
                    match StreamMessage::parse(&message) {
                        StreamMessage::Failure(error) => say(&feed, stream, &error),
                        StreamMessage::Patch(operations) => {
                            {
                                let mut state = shared.state.lock().unwrap();
                                state.document_errors.remove(stream);
                                if let Err(error) = apply(&mut state, &operations) {
                                    tracing::error!(stream, %error, "patch not applied");
                                }
                            }
                            if stream == RUNS_STREAM {
                                follow_runs(&shared);
                            }
                            shared.publish();
                        }
                        StreamMessage::Other => {}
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
                    if let StreamMessage::Patch(operations) = StreamMessage::parse(&message) {
                        let mut state = shared.state.lock().unwrap();
                        if let Err(error) =
                            wire::apply_patch(&mut state.queue_document, &operations)
                        {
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
/// without one is subscribed again while the run is active; a run that has
/// ended meanwhile is left to be read as history.
async fn follow_log(feed: &Weak<Shared>, run_id: &str) {
    loop {
        let Some(mut subscription) = feed
            .upgrade()
            .map(|shared| shared.subscribe(LOG_STREAM, "id", run_id))
        else {
            return;
        };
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
                        match LogMessage::parse(&message) {
                            LogMessage::Patch(operations) => {
                                state
                                    .logs
                                    .entry(run_id.to_owned())
                                    .or_default()
                                    .apply(&operations);
                                false
                            }
                            LogMessage::Finished => {
                                state.logs.entry(run_id.to_owned()).or_default().finish();
                                true
                            }
                            LogMessage::Failure(error) => {
                                tracing::error!(run_id, %error, "run log failed");
                                continue;
                            }
                            LogMessage::ReplayStarted | LogMessage::Ignored => continue,
                        }
                    };
                    shared.publish();
                    if ended {
                        return;
                    }
                }
                Some(Err(error)) if gone(&error) => return,
                None | Some(Err(_)) => break,
            }
        }
        drop(subscription);
        let still_active = feed.upgrade().is_some_and(|shared| {
            let state = shared.state.lock().unwrap();
            state.runs.iter().any(|r| r.id == run_id && r.is_active())
        });
        if !still_active {
            return;
        }
        tokio::time::sleep(RESUBSCRIBE_DELAY).await;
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
            Some(Ok(StreamEvent::Message(message))) => match LogMessage::parse(&message) {
                LogMessage::Patch(operations) => log.apply(&operations),
                LogMessage::Finished => {
                    log.finish();
                    return Some((log, true));
                }
                LogMessage::Failure(error) => {
                    tracing::error!(run_id, %error, "replay failed");
                    return Some((log, false));
                }
                LogMessage::ReplayStarted | LogMessage::Ignored => {}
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
    let path = RawRequest::path(&["rpc", "task-runs", run_id, "branch-status"]);
    let status = shared.client.json::<Value>(RawRequest::get(&path));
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
/// paths (lib/session-relations.ts). A session that cannot be read is left out.
async fn load_references(feed: Weak<Shared>) {
    let Some(shared) = feed.upgrade() else {
        return;
    };
    let id = shared.session_id.clone();
    let outbound = shared.client.route(&SESSION_REFS, &[&id], &[], None);
    let inbound = shared
        .client
        .route(&SESSION_REFS, &[&id], &[("direction", "inbound")], None);
    let client = shared.client.clone();
    drop(shared);
    let (outbound, inbound): (Result<Refs, _>, Result<Refs, _>) = futures::join!(outbound, inbound);
    let failed = outbound.is_err() || inbound.is_err();

    let mut by_session: Vec<(String, Relation)> = Vec::new();
    let mut paths: Vec<Reference> = Vec::new();
    let mut note = |other: String, relation: Relation| {
        if other == id {
            return;
        }
        match by_session.iter_mut().find(|(s, _)| *s == other) {
            Some((_, current)) => *current = (*current).min(relation),
            None => by_session.push((other, relation)),
        }
    };
    for view in outbound.iter().flat_map(|r| &r.refs) {
        match &view.session {
            Some(session) => note(session.id.to_string(), wire::relation(&view.kind, false)),
            None => {
                if let Some(path) = &view.label {
                    let reference = Reference::Path {
                        path: path.clone(),
                        is_directory: view.kind == "directory",
                        relation: Relation::Uses,
                    };
                    if !paths.contains(&reference) {
                        paths.push(reference);
                    }
                }
            }
        }
    }
    for view in inbound.iter().flat_map(|r| &r.refs) {
        if let Some(session) = &view.session {
            note(session.id.to_string(), wire::relation(&view.kind, true));
        }
    }
    let views = join_all(
        by_session
            .iter()
            .map(|(other, _)| client.route(&SESSION, &[other.as_str()], &[], None)),
    )
    .await;
    let mut references: Vec<Reference> = by_session
        .into_iter()
        .zip(views)
        .filter_map(|((other, relation), view)| {
            let view = view.ok()?;
            let facts = facts(&view);
            Some(Reference::Session {
                session: ReferencedSession {
                    id: other,
                    title: facts.title,
                    is_running: facts.is_running,
                    awaiting_input: facts.awaiting_input,
                    status: facts.status,
                },
                relation,
            })
        })
        .collect();
    references.extend(paths);
    if let Some(shared) = feed.upgrade() {
        {
            let mut state = shared.state.lock().unwrap();
            if !failed {
                state.references = references;
            }
            if !state.origin_asked {
                state.origin_asked = true;
                let task = shared.spawn(load_origin(Arc::downgrade(&shared)));
                state.tasks.push(task);
            }
            state.references_state = if failed {
                ReferencesState::Failed
            } else {
                ReferencesState::Loaded
            };
        }
        shared.publish();
    }
}

/// The fork edge's source history (conversation-fork-origin.tsx): the source's
/// runs up to the anchor replayed, or its last prompt and reply.
async fn load_origin(feed: Weak<Shared>) {
    let Some(shared) = feed.upgrade() else {
        return;
    };
    let client = shared.client.clone();
    let session = shared.session_id.clone();
    drop(shared);
    let refs = client
        .json::<server_contract::TaskContextRefsEnvelope>(RawRequest::get(RawRequest::path(&[
            "rpc",
            "tasks",
            &session,
            "context-refs",
        ])))
        .await;
    let Ok(refs) = refs else {
        if let Some(shared) = feed.upgrade() {
            // Asked again with the next references.
            shared.state.lock().unwrap().origin_asked = false;
        }
        return;
    };
    let Some((source, edge)) = refs
        .refs
        .iter()
        .filter(|r| r.kind == "fork")
        .find_map(|r| r.target_task_id.map(|t| (t.to_string(), r)))
    else {
        return;
    };
    let history = if edge.mode == "native" {
        #[derive(serde::Deserialize)]
        struct Runs {
            runs: Vec<Value>,
        }
        let runs = client
            .json::<Runs>(RawRequest::get(RawRequest::path(&[
                "rpc", "tasks", &source, "runs",
            ])))
            .await
            .map(|r| r.runs)
            .unwrap_or_default();
        let mut runs: Vec<Run> = runs.iter().filter_map(Run::parse).collect();
        runs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        let anchor = edge
            .metadata_json
            .as_deref()
            .and_then(|m| serde_json::from_str::<Value>(m).ok())
            .and_then(|m| m.get("run_id").and_then(Value::as_str).map(str::to_owned));
        let ids: Vec<String> = runs.iter().map(|r| r.id.clone()).collect();
        let mut entries = Vec::new();
        for id in ContinuationOrigin::inlined_runs(&ids, anchor.as_deref()) {
            let run = runs.iter().find(|r| r.id == id).expect("an inlined run");
            let subscription = client.subscribe(LOG_STREAM, {
                let id = id.clone();
                move || json!({ "id": id })
            });
            // Shown for reading only: a partial replay is better than a gap.
            let log = replay_from(subscription, &id).await.map(|(log, _)| log);
            entries.extend(wire::run_entries(run, log.as_ref(), None, false));
        }
        OriginHistory::Native(entries)
    } else {
        #[derive(serde::Deserialize)]
        struct LastMessage {
            user: Option<String>,
            assistant: Option<String>,
        }
        let last = client
            .json::<LastMessage>(RawRequest::get(RawRequest::path(&[
                "rpc",
                "tasks",
                &source,
                "last-message",
            ])))
            .await
            .ok();
        OriginHistory::Digest {
            user: last.as_ref().and_then(|l| l.user.clone()),
            assistant: last.and_then(|l| l.assistant),
        }
    };
    if let Some(shared) = feed.upgrade() {
        shared.state.lock().unwrap().continuation = Some(ContinuationOrigin {
            source_session_id: source,
            source_title: edge.label.clone(),
            history,
        });
        shared.publish();
    }
}

#[cfg(test)]
mod tests;
