//! The paired desktop's scheduled automations as the session list, the
//! session header and the conversation share them (automations-store.ts,
//! use-automations-sync.ts, use-automation-actions.ts, automation-read.ts).
//! The phone reads them, runs one now, and pauses or resumes it; creating
//! and editing stay on the desktop.
//!
//! - Fetched once, then again whenever a session's run starts or ends, which
//!   is when an automation's last result and next run change; runs starting
//!   and ending close together share one fetch.
//! - Every change fetches the list afterwards, so the screens show the
//!   desktop's word. Pause and Resume show the new state while under way; a
//!   change whose answer was lost is read again before it is reported failed.
//! - Once the session an automation reported into was viewed after the
//!   report, its runs are marked read, once per set of runs.
//! - A desktop without automations (an older host) answers nothing to show.
use super::model::{outcome_unknown, Observed};
use super::Client;
use crate::api::ApiError;
use chrono::{DateTime, Utc};
use futures::channel::mpsc;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde_json::Value;
use server_contract::{
    Automation, AutomationDetail, AutomationId, AutomationList, AutomationOutcome, AutomationRun,
    AutomationTrigger, TaskId, UpdateAutomationRequest,
};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

/// Runs starting and ending within this share one fetch.
pub const REFRESH_DELAY: Duration = Duration::from_millis(400);

/// What a toast tells (en.ts automationRunStarted / automationActionFailed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    RunStarted { name: String },
    ActionFailed,
}

impl Notice {
    pub fn text(&self) -> String {
        match self {
            Self::RunStarted { name } => format!("Started a run of “{name}”."),
            Self::ActionFailed => "Could not update the automation.".into(),
        }
    }
}

/// An action of an automation's menu (the session header's schedule chip).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationAction {
    RunNow,
    Pause,
    Resume,
}

impl AutomationAction {
    /// The `-ChroAutomation` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "run-now" => Some(Self::RunNow),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            _ => None,
        }
    }
}

/// What a session's conversation knows of the runs that divide it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Timeline {
    /// No automation runs in this session.
    None,
    /// Laid out once the runs are known, so the dividers are there from the first frame.
    Loading,
    /// The session's runs, oldest first, read in the automation's time zone.
    Ready {
        runs: Vec<AutomationRun>,
        timezone: String,
    },
}

/// The list as the screens ask it: whose is this session, is it quiet, what
/// was its latest run (automations-store.ts `derive`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutomationIndex {
    pub list: AutomationList,
    by_session: HashMap<TaskId, usize>,
    run_by_session: HashMap<TaskId, AutomationRun>,
    quiet: HashSet<TaskId>,
}

impl AutomationIndex {
    pub fn new(list: AutomationList) -> Self {
        let mut by_session = HashMap::new();
        // A session an automation continues and every session it ran in are its own.
        for (i, automation) in list.automations.iter().enumerate() {
            for id in automation.session_ids.iter().chain(&automation.session_id) {
                by_session.insert(*id, i);
            }
        }
        let run_by_session = list
            .session_runs
            .iter()
            .filter_map(|run| run.session_id.map(|id| (id, run.clone())))
            .collect();
        let quiet = list.quiet_session_ids.iter().copied().collect();
        Self {
            list,
            by_session,
            run_by_session,
            quiet,
        }
    }

    pub fn automations(&self) -> &[Automation] {
        &self.list.automations
    }

    pub fn for_session(&self, session: TaskId) -> Option<&Automation> {
        self.by_session
            .get(&session)
            .map(|i| &self.list.automations[*i])
    }

    pub fn by_id(&self, id: AutomationId) -> Option<&Automation> {
        self.list.automations.iter().find(|a| a.id == id)
    }

    /// The session's latest automation run.
    pub fn latest_run(&self, session: TaskId) -> Option<&AutomationRun> {
        self.run_by_session.get(&session)
    }

    /// The session's last run stays out of the inbox, so it reads as viewed.
    pub fn is_quiet(&self, session: TaskId) -> bool {
        self.quiet.contains(&session)
    }
}

/// One set of runs to hand the desktop as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub automation: AutomationId,
    /// Names the runs, so each set of reads is sent once.
    pub key: String,
}

/// The unread automations whose reports the user has since seen: every
/// session they have an unread run in was viewed after that run finished.
pub fn to_mark_read(
    automations: &[Automation],
    session_runs: &[AutomationRun],
    viewed_at: &HashMap<TaskId, DateTime<Utc>>,
) -> Vec<Read> {
    automations
        .iter()
        .filter(|a| a.unread)
        .filter_map(|automation| {
            let pending: Vec<_> = session_runs
                .iter()
                .filter(|r| {
                    r.automation_id == automation.id
                        && r.read_at.is_none()
                        && r.outcome != AutomationOutcome::Running
                })
                .collect();
            let seen = !pending.is_empty()
                && pending.iter().all(|run| {
                    run.session_id
                        .and_then(|id| viewed_at.get(&id))
                        .is_some_and(|viewed| {
                            *viewed
                                >= run
                                    .finished_at
                                    .or(run.started_at)
                                    .unwrap_or(run.scheduled_for)
                        })
                });
            seen.then(|| {
                let mut ids: Vec<String> = pending.iter().map(|r| r.id.to_string()).collect();
                ids.sort();
                Read {
                    automation: automation.id,
                    key: format!("{}:{}", automation.id, ids.join(",")),
                }
            })
        })
        .collect()
}

/// The runs that belong in a session's conversation, oldest first
/// (run-timeline.ts). A run that never reached a session belongs to the
/// session the automation keeps; with a new session per run it belongs to none.
pub fn session_runs(
    automation: &Automation,
    runs: &[AutomationRun],
    session: TaskId,
) -> Vec<AutomationRun> {
    let keeps_this_session = automation.reuse_session && automation.session_id == Some(session);
    runs.iter()
        .filter(|run| {
            run.session_id
                .map_or(keeps_this_session, |id| id == session)
        })
        .rev()
        .cloned()
        .collect()
}

/// The desktop's `/rpc/automations` routes.
#[derive(Clone)]
pub struct AutomationsService {
    client: Client,
}

impl AutomationsService {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// `None` when the desktop has no automations to offer (an older host refuses the routes).
    pub async fn list(&self) -> Result<Option<AutomationList>, ApiError> {
        let response = match self
            .client
            .send(RawRequest::route(&routes::AUTOMATIONS, &[]))
            .await
        {
            Err(error) if error.code.as_str() == "forbidden" => return Ok(None),
            other => other?,
        };
        if matches!(response.status(), 403 | 404) {
            return Ok(None);
        }
        super::decode_json(response).map(Some)
    }

    /// The automation with its runs, newest first.
    pub async fn detail(&self, id: AutomationId) -> Result<AutomationDetail, ApiError> {
        self.client
            .json(RawRequest::route(&routes::AUTOMATION, &[&id.to_string()]))
            .await
    }

    pub async fn set_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> Result<Automation, ApiError> {
        self.client
            .json(
                RawRequest::route(&routes::AUTOMATION_UPDATE, &[&id.to_string()]).body(
                    &UpdateAutomationRequest {
                        enabled: Some(enabled),
                        ..Default::default()
                    },
                ),
            )
            .await
    }

    /// Runs it now, skipping the precheck.
    pub async fn run_now(&self, id: AutomationId) -> Result<AutomationRun, ApiError> {
        self.client
            .json(RawRequest::route(
                &routes::AUTOMATION_RUN,
                &[&id.to_string()],
            ))
            .await
    }

    /// Marks every run of the automation read.
    pub async fn mark_read(&self, id: AutomationId) -> Result<Value, ApiError> {
        self.client
            .json(RawRequest::route(
                &routes::AUTOMATION_READ,
                &[&id.to_string()],
            ))
            .await
    }
}

#[derive(Clone, Debug, Default)]
struct State {
    index: AutomationIndex,
    /// The first answer has come: a list, an older host's refusal, or a failure.
    settled: bool,
    /// Each automation's runs (its detail, newest first), for the conversations open.
    runs: HashMap<AutomationId, Vec<AutomationRun>>,
    /// Pause or Resume under way: the state it asked for.
    requested: HashMap<AutomationId, bool>,
    /// Sessions whose conversation is on screen, counted.
    viewing: HashMap<TaskId, usize>,
    run_signature: Option<String>,
    last_refresh_failed: bool,
    sent_reads: HashSet<String>,
    viewed_at: HashMap<TaskId, DateTime<Utc>>,
    loading_details: HashSet<AutomationId>,
    /// Refreshes asked for, and the number the last finished fetch covered.
    asked: u64,
    covered: u64,
    /// Bumped by `reset`, so a fetch for the previous desktop lands nowhere.
    generation: u64,
}

/// The automations of the active desktop. Clones share them.
#[derive(Clone)]
pub struct AutomationsModel {
    inner: Arc<Inner>,
}

struct Inner {
    service: AutomationsService,
    runtime: tokio::runtime::Handle,
    state: Observed<State>,
    fetching: tokio::sync::Mutex<()>,
    pending_refresh: Mutex<Option<JoinHandle<()>>>,
    notices: Mutex<Option<mpsc::UnboundedSender<Notice>>>,
    refresh_delay: Duration,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(task) = self.pending_refresh.get_mut().ok().and_then(Option::take) {
            task.abort();
        }
    }
}

impl AutomationsModel {
    pub fn new(client: Client) -> Self {
        Self::with_refresh_delay(client, REFRESH_DELAY)
    }

    pub fn with_refresh_delay(client: Client, refresh_delay: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                runtime: client.runtime().clone(),
                service: AutomationsService::new(client),
                state: Observed::new(State::default()),
                fetching: tokio::sync::Mutex::new(()),
                pending_refresh: Mutex::new(None),
                notices: Mutex::new(None),
                refresh_delay,
            }),
        }
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.state.changes()
    }

    /// The toasts the actions raise; a later call takes them over.
    pub fn notices(&self) -> mpsc::UnboundedReceiver<Notice> {
        let (sender, receiver) = mpsc::unbounded();
        if let Ok(mut slot) = self.inner.notices.lock() {
            *slot = Some(sender);
        }
        receiver
    }

    fn notify(&self, notice: Notice) {
        if let Some(sender) = self.inner.notices.lock().ok().and_then(|s| s.clone()) {
            let _ = sender.unbounded_send(notice);
        }
    }

    fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> impl Future<Output = T> + 'static {
        let task = self.inner.runtime.spawn(work);
        async move { task.await.expect("automation work does not panic") }
    }

    // Reading

    pub fn is_settled(&self) -> bool {
        self.inner.state.read(|s| s.settled)
    }

    pub fn automations(&self) -> Vec<Automation> {
        self.inner.state.read(|s| {
            s.index
                .automations()
                .iter()
                .map(|a| applying(a, &s.requested))
                .collect()
        })
    }

    /// The automation the session belongs to, with a Pause or Resume under way already applied.
    pub fn automation_for_session(&self, session: TaskId) -> Option<Automation> {
        self.inner.state.read(|s| {
            s.index
                .for_session(session)
                .map(|a| applying(a, &s.requested))
        })
    }

    pub fn is_quiet(&self, session: TaskId) -> bool {
        self.inner.state.read(|s| s.index.is_quiet(session))
    }

    pub fn latest_run(&self, session: TaskId) -> Option<AutomationRun> {
        self.inner
            .state
            .read(|s| s.index.latest_run(session).cloned())
    }

    pub fn timeline(&self, session: TaskId) -> Timeline {
        self.inner.state.read(|s| {
            if !s.settled {
                return Timeline::Loading;
            }
            let Some(automation) = s.index.for_session(session) else {
                return Timeline::None;
            };
            match s.runs.get(&automation.id) {
                Some(runs) => Timeline::Ready {
                    runs: session_runs(automation, runs, session),
                    timezone: automation.timezone.clone(),
                },
                // Without a run here there is nothing to place: show the conversation at once.
                None if s.index.latest_run(session).is_none() => Timeline::Ready {
                    runs: Vec::new(),
                    timezone: automation.timezone.clone(),
                },
                None => Timeline::Loading,
            }
        })
    }

    // Keeping current

    /// Another desktop became active: nothing of this one's automations stays.
    pub fn reset(&self) {
        if let Some(task) = self
            .inner
            .pending_refresh
            .lock()
            .ok()
            .and_then(|mut p| p.take())
        {
            task.abort();
        }
        self.inner.state.update(|s| {
            *s = State {
                generation: s.generation + 1,
                viewing: std::mem::take(&mut s.viewing),
                ..State::default()
            }
        });
    }

    /// Follows the session list: a run starting or stopping anywhere fetches
    /// the list again. The first call fetches it at once.
    pub fn follow(&self, sessions: impl IntoIterator<Item = (TaskId, bool)>) {
        let mut entries: Vec<String> = sessions
            .into_iter()
            .map(|(id, running)| format!("{id}:{running}"))
            .collect();
        entries.sort();
        let signature = entries.join("|");
        let first = self.inner.state.update(|s| {
            let first = s.run_signature.is_none();
            // A fetch that failed (the link was not up yet) is tried again on the list's next news.
            let changed = s.run_signature.as_deref() != Some(&signature) || s.last_refresh_failed;
            s.run_signature = Some(signature);
            if first {
                Some(true)
            } else if changed {
                Some(false)
            } else {
                None
            }
        });
        let Some(first) = first else { return };
        let this = self.clone();
        let delay = if first {
            Duration::ZERO
        } else {
            self.inner.refresh_delay
        };
        let task = self.inner.runtime.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            this.refresh_now().await;
        });
        if let Some(old) = self
            .inner
            .pending_refresh
            .lock()
            .ok()
            .and_then(|mut p| p.replace(task))
        {
            old.abort();
        }
    }

    /// One fetch at a time; one asked for meanwhile runs once more after it,
    /// so the last answer follows the last change.
    pub fn refresh(&self) -> impl Future<Output = ()> + 'static {
        let this = self.clone();
        self.run(async move { this.refresh_now().await })
    }

    async fn refresh_now(&self) {
        let asked = self.inner.state.update(|s| {
            s.asked += 1;
            s.asked
        });
        let _fetching = self.inner.fetching.lock().await;
        let (covered, covering, generation) = self
            .inner
            .state
            .read(|s| (s.covered, s.asked, s.generation));
        if covered >= asked {
            return;
        }
        let result = self.inner.service.list().await;
        let applied = self.inner.state.update(|s| {
            if s.generation != generation {
                return false;
            }
            match result {
                Ok(list) => {
                    s.index = AutomationIndex::new(list.unwrap_or_default());
                    s.last_refresh_failed = false;
                }
                Err(_) => s.last_refresh_failed = true,
            }
            s.settled = true;
            s.covered = covering;
            true
        });
        if applied {
            self.send_reads();
            self.load_viewed_details().await;
        }
    }

    /// A conversation on screen asks for its automation's runs, again after every list fetch.
    pub fn begin_viewing(&self, session: TaskId) {
        self.inner
            .state
            .update(|s| *s.viewing.entry(session).or_default() += 1);
        let this = self.clone();
        self.inner
            .runtime
            .spawn(async move { this.load_viewed_details().await });
    }

    pub fn end_viewing(&self, session: TaskId) {
        self.inner.state.update(|s| {
            if let Some(count) = s.viewing.get_mut(&session) {
                *count -= 1;
                if *count == 0 {
                    s.viewing.remove(&session);
                }
            }
        });
    }

    async fn load_viewed_details(&self) {
        let ids: Vec<AutomationId> = self.inner.state.update(|s| {
            let wanted: HashSet<AutomationId> = s
                .viewing
                .keys()
                .filter_map(|id| s.index.for_session(*id).map(|a| a.id))
                .collect();
            let start: Vec<_> = wanted
                .into_iter()
                .filter(|id| !s.loading_details.contains(id))
                .collect();
            s.loading_details.extend(start.iter().copied());
            start
        });
        let loads = ids.into_iter().map(|id| {
            let this = self.clone();
            async move {
                let detail = this.inner.service.detail(id).await;
                this.inner.state.update(|s| {
                    s.loading_details.remove(&id);
                    match detail {
                        Ok(detail) => {
                            s.runs.insert(id, detail.runs);
                        }
                        // Shown without dividers rather than not at all; runs read before stay.
                        Err(_) => {
                            s.runs.entry(id).or_default();
                        }
                    }
                });
            }
        });
        futures::future::join_all(loads).await;
    }

    // Reads

    /// The read watermarks (the shared `session:read-state:v1`): reports of
    /// sessions viewed since are marked read, each set of runs once.
    pub fn note_views(&self, viewed_at: HashMap<TaskId, DateTime<Utc>>) {
        self.inner.state.update(|s| s.viewed_at = viewed_at);
        self.send_reads();
    }

    /// Explicitly marks every run of `id` read and refreshes the list.
    pub fn mark_read(&self, id: AutomationId) -> impl Future<Output = ()> + 'static {
        let this = self.clone();
        self.run(async move {
            let _ = this.inner.service.mark_read(id).await;
            this.refresh_now().await;
        })
    }

    fn send_reads(&self) {
        let reads = self.inner.state.update(|s| {
            let reads: Vec<Read> = to_mark_read(
                s.index.automations(),
                &s.index.list.session_runs,
                &s.viewed_at,
            )
            .into_iter()
            .filter(|read| !s.sent_reads.contains(&read.key))
            .collect();
            s.sent_reads.extend(reads.iter().map(|r| r.key.clone()));
            reads
        });
        for read in reads {
            let this = self.clone();
            self.inner.runtime.spawn(async move {
                if this.inner.service.mark_read(read.automation).await.is_err() {
                    this.inner.state.update(|s| s.sent_reads.remove(&read.key));
                }
                this.refresh_now().await;
            });
        }
    }

    // Actions

    /// Run now, skipping the precheck. A run whose answer was lost counts as
    /// started when the desktop's list shows a manual run it did not have before.
    pub fn run_now(&self, automation: &Automation) -> impl Future<Output = ()> + 'static {
        let this = self.clone();
        let (id, name) = (automation.id, automation.name.clone());
        self.run(async move {
            let before = this.inner.state.read(|s| {
                s.index
                    .by_id(id)
                    .and_then(|a| a.last_run.as_ref().map(|r| r.id))
            });
            match this.inner.service.run_now(id).await {
                Ok(_) => {
                    this.notify(Notice::RunStarted { name });
                    this.refresh_now().await;
                }
                Err(error) if outcome_unknown(&error) => {
                    this.refresh_now().await;
                    let started = this.inner.state.read(|s| {
                        s.index
                            .by_id(id)
                            .and_then(|a| a.last_run.as_ref())
                            .is_some_and(|r| {
                                Some(r.id) != before && r.trigger == AutomationTrigger::Manual
                            })
                    });
                    this.notify(if started {
                        Notice::RunStarted { name }
                    } else {
                        Notice::ActionFailed
                    });
                }
                Err(_) => {
                    this.notify(Notice::ActionFailed);
                    this.refresh_now().await;
                }
            }
        })
    }

    /// Runs one of the menu's actions; its outcome comes as a notice when there is one to tell.
    pub fn perform(
        &self,
        action: AutomationAction,
        automation: &Automation,
    ) -> impl Future<Output = ()> + 'static {
        let work: futures::future::LocalBoxFuture<'static, ()> = match action {
            AutomationAction::RunNow => Box::pin(self.run_now(automation)),
            AutomationAction::Pause => Box::pin(self.set_enabled(automation, false)),
            AutomationAction::Resume => Box::pin(self.set_enabled(automation, true)),
        };
        work
    }

    /// Pause or Resume. The new state shows at once; a lost answer is read
    /// again, and is no failure when the desktop holds the state asked for.
    pub fn set_enabled(
        &self,
        automation: &Automation,
        enabled: bool,
    ) -> impl Future<Output = ()> + 'static {
        let this = self.clone();
        let id = automation.id;
        self.run(async move {
            this.inner.state.update(|s| s.requested.insert(id, enabled));
            match this.inner.service.set_enabled(id, enabled).await {
                Ok(_) => this.refresh_now().await,
                Err(error) if outcome_unknown(&error) => {
                    this.refresh_now().await;
                    let holds = this
                        .inner
                        .state
                        .read(|s| s.index.by_id(id).map(|a| a.enabled) == Some(enabled));
                    if !holds {
                        this.notify(Notice::ActionFailed);
                    }
                }
                Err(_) => {
                    this.notify(Notice::ActionFailed);
                    this.refresh_now().await;
                }
            }
            this.inner.state.update(|s| s.requested.remove(&id));
        })
    }
}

fn applying(automation: &Automation, requested: &HashMap<AutomationId, bool>) -> Automation {
    let mut shown = automation.clone();
    if let Some(enabled) = requested.get(&automation.id) {
        shown.enabled = *enabled;
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use mobile_link::client::testing::{default_answer, ok, Answer, FakeDesk, Received};
    use serde_json::json;
    use uuid::Uuid;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    fn answer(r: &Received, status: u16, body: Value) -> Vec<Answer> {
        vec![ok(&r.id, json!({"status": status, "body": body}))]
    }

    const AUTOMATION: &str = "00000000-0000-0000-0000-00000000000a";

    fn session() -> TaskId {
        "00000000-0000-0000-0000-000000000001".parse().unwrap()
    }

    fn run(id: u8, outcome: &str, trigger: &str, finished: &str, read: bool) -> Value {
        json!({
            "id": Uuid::from_u128(0xb00 + id as u128).to_string(),
            "automation_id": AUTOMATION,
            "scheduled_for": "2026-12-01T09:00:00Z",
            "started_at": "2026-12-01T09:00:00Z",
            "finished_at": finished,
            "trigger": trigger,
            "outcome": outcome,
            "session_id": session().to_string(),
            "read_at": if read { json!("2026-12-01T10:00:00Z") } else { Value::Null },
        })
    }

    fn automation(enabled: bool, unread: bool, last_run: Value) -> Value {
        json!({
            "id": AUTOMATION, "project_id": Uuid::nil().to_string(), "project_name": "P",
            "name": "Nightly", "prompt": "check", "schedule": {"kind": "daily", "time": "09:00"},
            "timezone": "Asia/Tokyo", "executor_profile": null, "use_worktree": false,
            "reuse_session": true, "session_id": session().to_string(), "precheck_command": null,
            "precheck_timeout_secs": 60, "notify": "reported", "missed_run_grace_minutes": 60,
            "enabled": enabled, "completed": false, "next_run_at": null,
            "created_at": "2026-11-01T00:00:00Z", "updated_at": "2026-11-01T00:00:00Z",
            "last_run": last_run, "unread": unread, "session_ids": [session().to_string()],
        })
    }

    /// A desktop with one automation whose state the test scripts.
    struct Desk {
        desk: FakeDesk,
        list: Arc<Mutex<Value>>,
        lose_writes: Arc<Mutex<bool>>,
    }

    fn desk() -> Desk {
        let desk = FakeDesk::new();
        let list = Arc::new(Mutex::new(json!({
            "automations": [automation(true, true, run(1, "reported", "schedule", "2026-12-01T09:05:00Z", false))],
            "quiet_session_ids": [],
            "session_runs": [run(1, "reported", "schedule", "2026-12-01T09:05:00Z", false)],
        })));
        let lose = Arc::new(Mutex::new(false));
        let (l, lw) = (list.clone(), lose.clone());
        desk.answer(move |r| {
            let path = r.params["path"].as_str().unwrap_or("");
            let method = r.params["method"].as_str().unwrap_or("");
            let base = format!("/rpc/automations/{AUTOMATION}");
            let mut list = l.lock().unwrap();
            if r.method != "request" {
                return default_answer(r);
            }
            if path == "/rpc/automations" {
                return answer(r, 200, list.clone());
            }
            let current = list["automations"][0].clone();
            let reply = if path == base && method == "GET" {
                answer(r, 200, json!({"automation": current, "runs": [run(2, "no_report", "schedule", "2026-12-02T09:01:00Z", true), run(1, "reported", "schedule", "2026-12-01T09:05:00Z", false)]}))
            } else if path == base && method == "PATCH" {
                list["automations"][0]["enabled"] = r.params["body"]["enabled"].clone();
                answer(r, 200, list["automations"][0].clone())
            } else if path == format!("{base}/run") {
                let started = run(3, "running", "manual", "2026-12-03T00:00:00Z", false);
                list["automations"][0]["last_run"] = started.clone();
                answer(r, 200, started)
            } else if path == format!("{base}/read") {
                list["automations"][0]["unread"] = json!(false);
                answer(r, 200, list["automations"][0].clone())
            } else {
                return default_answer(r);
            };
            if method != "GET" && std::mem::take(&mut *lw.lock().unwrap()) {
                return vec![Answer::Silence];
            }
            reply
        });
        Desk {
            desk,
            list,
            lose_writes: lose,
        }
    }

    fn requests(desk: &FakeDesk, path_end: &str) -> usize {
        desk.received("request")
            .iter()
            .filter(|r| {
                r.params["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with(path_end))
            })
            .count()
    }

    #[tokio::test(start_paused = true)]
    async fn the_list_answers_whose_session_it_is_and_the_viewed_conversation_gets_its_runs() {
        let desk = desk();
        let client = client(&desk.desk).await;
        let model = AutomationsModel::new(client.clone());
        assert_eq!(model.timeline(session()), Timeline::Loading);
        model.refresh().await;
        assert!(model.is_settled());
        assert_eq!(
            model.automation_for_session(session()).unwrap().name,
            "Nightly"
        );
        assert_eq!(
            model.timeline(session()),
            Timeline::Loading,
            "a run here waits for the details"
        );
        model.begin_viewing(session());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let Timeline::Ready { runs, timezone } = model.timeline(session()) else {
            panic!("ready after the details")
        };
        assert_eq!(timezone, "Asia/Tokyo");
        assert_eq!(runs.len(), 2);
        assert!(runs[0].finished_at < runs[1].finished_at, "oldest first");
        model.end_viewing(session());
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn an_older_desktop_without_automations_settles_empty() {
        let desk = FakeDesk::new();
        let client = client(&desk).await;
        let model = AutomationsModel::new(client.clone());
        model.refresh().await;
        assert!(model.is_settled());
        assert!(model.automations().is_empty());
        assert_eq!(model.timeline(session()), Timeline::None);
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn pause_shows_at_once_and_a_lost_answer_is_read_again() {
        let desk = desk();
        let client = client(&desk.desk).await;
        let model = AutomationsModel::new(client.clone());
        let mut notices = model.notices();
        model.refresh().await;
        let nightly = model.automations()[0].clone();
        *desk.lose_writes.lock().unwrap() = true;
        let pausing = tokio::spawn(model.set_enabled(&nightly, false));
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(
            !model.automation_for_session(session()).unwrap().enabled,
            "shown at once"
        );
        pausing.await.unwrap();
        assert!(!model.automations()[0].enabled);
        assert!(notices.try_recv().is_err(), "it landed: nothing to report");

        *desk.lose_writes.lock().unwrap() = true;
        model.run_now(&nightly).await;
        assert_eq!(
            notices.next().await,
            Some(Notice::RunStarted {
                name: "Nightly".into()
            })
        );
        assert_eq!(
            Notice::ActionFailed.text(),
            "Could not update the automation."
        );
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_viewed_after_it_finished_is_marked_read_once() {
        let desk = desk();
        let client = client(&desk.desk).await;
        let model = AutomationsModel::new(client.clone());
        model.refresh().await;
        let before: DateTime<Utc> = "2026-12-01T09:00:00Z".parse().unwrap();
        model.note_views(HashMap::from([(session(), before)]));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            requests(&desk.desk, "/read"),
            0,
            "viewed before the report finished"
        );
        let after: DateTime<Utc> = "2026-12-01T10:00:00Z".parse().unwrap();
        model.note_views(HashMap::from([(session(), after)]));
        model.note_views(HashMap::from([(session(), after)]));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(requests(&desk.desk, "/read"), 1);
        assert!(!desk.list.lock().unwrap()["automations"][0]["unread"]
            .as_bool()
            .unwrap());
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn runs_starting_and_ending_together_share_one_fetch() {
        let desk = desk();
        let client = client(&desk.desk).await;
        let model = AutomationsModel::new(client.clone());
        model.follow([(session(), false)]);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            requests(&desk.desk, "/rpc/automations"),
            1,
            "the first call fetches at once"
        );
        model.follow([(session(), true)]);
        model.follow([(session(), false)]);
        model.follow([(session(), true)]);
        tokio::time::sleep(REFRESH_DELAY * 2).await;
        assert_eq!(requests(&desk.desk, "/rpc/automations"), 2);
        model.follow([(session(), true)]);
        tokio::time::sleep(REFRESH_DELAY * 2).await;
        assert_eq!(
            requests(&desk.desk, "/rpc/automations"),
            2,
            "no news, no fetch"
        );
        client.link().stop();
    }

    #[test]
    fn a_run_without_a_session_belongs_to_the_session_the_automation_keeps() {
        let automation: Automation =
            serde_json::from_value(automation(true, false, Value::Null)).unwrap();
        let mut orphan: AutomationRun = serde_json::from_value(run(
            4,
            "skipped_missed",
            "schedule",
            "2026-12-04T00:00:00Z",
            true,
        ))
        .unwrap();
        orphan.session_id = None;
        let other: TaskId = "00000000-0000-0000-0000-000000000009".parse().unwrap();
        assert_eq!(
            session_runs(&automation, &[orphan.clone()], session()).len(),
            1
        );
        assert!(session_runs(&automation, &[orphan], other).is_empty());
    }
}
