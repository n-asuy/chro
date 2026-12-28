//! The automation list, shared by the left panel, the automations tab, the
//! session tree and header, the inbox and the edge toolbar. One list rather
//! than a request per row: the tree asks "is this session an automation's,
//! is it quiet?" for every row.
//!
//! Every change refetches the list afterwards, so what the UI shows is the
//! server's word, never a local guess. The Slack workspaces and webhook
//! signing keys that event triggers name are kept the same way.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use backend_protocol::{
    Automation, AutomationId, AutomationList, AutomationOrigin, AutomationOutcome, AutomationRun,
    AutomationRunId, AutomationSettings, AutomationSlackConnection, AutomationWebhookKey,
    ConfiguredAutomationList, ConfiguredAutomationView, IntakeRun, Task, TaskId,
};
use chrono::{DateTime, Utc};
use ui_core::i18n::Locale;

use super::list::{automations_by_session, enabled_automation_count, runs_by_session};

#[derive(Debug, Default)]
pub(crate) struct AutomationsState {
    /// The first answer has arrived.
    loaded: bool,
    error: Option<String>,
    /// The list as every reader takes it: automations and runs without
    /// their trigger settings and origins, which are kept beside it.
    list: AutomationList,
    /// Each automation's trigger and safety settings, by its index in `list`.
    settings: Vec<AutomationSettings>,
    /// Where each external run came from, as the server snapshotted it.
    origins: HashMap<AutomationRunId, AutomationOrigin>,
    by_session: HashMap<TaskId, usize>,
    run_by_session: HashMap<TaskId, usize>,
    quiet: HashSet<TaskId>,
    refresh: RefreshGate,
    /// Read marks already handed to the server (see [`super::read`]).
    sent_reads: HashSet<String>,
    /// The task run state the list was last refreshed for.
    run_signature: Option<u64>,
    /// Bumps whenever the automations themselves change, so views derived
    /// from them (the tab's grouped rows) rebuild only then.
    revision: u64,
}

impl AutomationsState {
    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn automations(&self) -> &[Automation] {
        &self.list.automations
    }

    pub(crate) fn session_runs(&self) -> &[AutomationRun] {
        &self.list.session_runs
    }

    pub(crate) fn automation(&self, id: AutomationId) -> Option<&Automation> {
        self.list
            .automations
            .iter()
            .find(|automation| automation.id == id)
    }

    /// What starts the automation and the limits each run gets.
    pub(crate) fn settings(&self, id: AutomationId) -> Option<&AutomationSettings> {
        self.list
            .automations
            .iter()
            .position(|automation| automation.id == id)
            .and_then(|index| self.settings.get(index))
    }

    /// The settings of the automation at `index` of [`Self::automations`].
    pub(crate) fn settings_at(&self, index: usize) -> Option<&AutomationSettings> {
        self.settings.get(index)
    }

    /// Where an external run came from; `None` for a scheduled or manual one.
    pub(crate) fn origin(&self, run: AutomationRunId) -> Option<&AutomationOrigin> {
        self.origins.get(&run)
    }

    /// Keep the origins of runs the detail route sent, and hand back the
    /// runs as every reader takes them.
    pub(crate) fn record_runs(&mut self, runs: Vec<IntakeRun>) -> Vec<AutomationRun> {
        runs.into_iter()
            .map(|run| record_origin(&mut self.origins, run))
            .collect()
    }

    /// The automation a session belongs to, if any.
    pub(crate) fn for_session(&self, task_id: TaskId) -> Option<&Automation> {
        self.by_session
            .get(&task_id)
            .and_then(|index| self.list.automations.get(*index))
    }

    /// The session's latest automation run, if any.
    pub(crate) fn run_for_session(&self, task_id: TaskId) -> Option<&AutomationRun> {
        self.run_by_session
            .get(&task_id)
            .and_then(|index| self.list.session_runs.get(*index))
    }

    /// Whether the session's last automation run stays out of the inbox: the
    /// session then reads as viewed.
    pub(crate) fn is_quiet(&self, task_id: TaskId) -> bool {
        self.quiet.contains(&task_id)
    }

    pub(crate) fn quiet_session_ids(&self) -> &HashSet<TaskId> {
        &self.quiet
    }

    pub(crate) fn enabled_count(&self) -> usize {
        enabled_automation_count(&self.list.automations)
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn apply(&mut self, list: ConfiguredAutomationList) {
        let mut settings = Vec::with_capacity(list.automations.len());
        let automations = list
            .automations
            .into_iter()
            .map(|view| {
                let (automation, view_settings) = split_view(view, &mut self.origins);
                settings.push(view_settings);
                automation
            })
            .collect();
        let list = AutomationList {
            automations,
            quiet_session_ids: list.quiet_session_ids,
            session_runs: self.record_runs(list.session_runs),
        };
        if !self.loaded || self.list.automations != list.automations || self.settings != settings {
            self.revision = self.revision.wrapping_add(1);
        }
        self.settings = settings;
        self.by_session = automations_by_session(&list.automations);
        self.run_by_session = runs_by_session(&list.session_runs);
        self.quiet = list.quiet_session_ids.iter().copied().collect();
        self.list = list;
        self.loaded = true;
        self.error = None;
    }

    /// A failed fetch keeps the last list on screen.
    pub(crate) fn fail(&mut self, error: String) {
        self.loaded = true;
        self.error = Some(error);
    }

    pub(crate) fn refresh_gate(&mut self) -> &mut RefreshGate {
        &mut self.refresh
    }

    /// Records a read mark as sent; `false` if it already was.
    pub(crate) fn begin_read(&mut self, key: &str) -> bool {
        self.sent_reads.insert(key.to_owned())
    }

    /// A read the server refused is tried again later.
    pub(crate) fn forget_read(&mut self, key: &str) {
        self.sent_reads.remove(key);
    }

    /// Whether `tasks` show a run starting or ending since the last call: an
    /// automation's last result and next run change exactly then. The first
    /// call always answers yes.
    pub(crate) fn runs_changed(&mut self, tasks: &[Task]) -> bool {
        let signature = run_signature(tasks);
        let changed = self.run_signature != Some(signature);
        self.run_signature = Some(signature);
        changed
    }

    /// Whether to tell the user now that `task_id`'s run ended, after
    /// `attempt` (from 1) looks at the list. See [`QuietCheck`].
    pub(crate) fn quiet_check(&self, task_id: TaskId, attempt: u32) -> QuietCheck {
        let settling = self
            .run_for_session(task_id)
            .is_some_and(|run| run.outcome == AutomationOutcome::Running);
        if settling && attempt < SETTLE_ATTEMPTS {
            QuietCheck::Wait
        } else if self.is_quiet(task_id) {
            QuietCheck::Quiet
        } else {
            QuietCheck::Tell
        }
    }

    /// Whether a run that ended has to wait for the list before the user is
    /// told: only while there are automations at all.
    pub(crate) fn tells_at_once(&self) -> bool {
        self.list.automations.is_empty()
    }
}

/// An automation as every reader takes it, and its settings.
fn split_view(
    view: ConfiguredAutomationView,
    origins: &mut HashMap<AutomationRunId, AutomationOrigin>,
) -> (Automation, AutomationSettings) {
    let a = view.automation;
    let automation = Automation {
        id: a.id,
        project_id: a.project_id,
        project_name: a.project_name,
        name: a.name,
        prompt: a.prompt,
        schedule: a.schedule,
        timezone: a.timezone,
        executor_profile: a.executor_profile,
        use_worktree: a.use_worktree,
        reuse_session: a.reuse_session,
        session_id: a.session_id,
        precheck_command: a.precheck_command,
        precheck_timeout_secs: a.precheck_timeout_secs,
        notify: a.notify,
        missed_run_grace_minutes: a.missed_run_grace_minutes,
        enabled: a.enabled,
        completed: a.completed,
        next_run_at: a.next_run_at,
        created_at: a.created_at,
        updated_at: a.updated_at,
        last_run: a.last_run.map(|run| record_origin(origins, run)),
        unread: a.unread,
        session_ids: a.session_ids,
    };
    (automation, view.settings)
}

/// A later answer replaces an earlier one: an intake's status moves (held,
/// then admitted or declined) while its run keeps its id.
fn record_origin(
    origins: &mut HashMap<AutomationRunId, AutomationOrigin>,
    run: IntakeRun,
) -> AutomationRun {
    if let Some(origin) = run.external {
        origins.insert(run.run.id, origin);
    }
    run.run
}

/// A schedule-only list as the configured routes send it, for tests that
/// build their list from plain automations.
#[cfg(test)]
pub(crate) fn configured(list: AutomationList) -> ConfiguredAutomationList {
    let run = |run: AutomationRun| IntakeRun {
        run,
        external: None,
    };
    ConfiguredAutomationList {
        automations: list
            .automations
            .into_iter()
            .map(|a| backend_protocol::ConfiguredAutomation {
                automation: backend_protocol::Automation {
                    id: a.id,
                    project_id: a.project_id,
                    project_name: a.project_name,
                    name: a.name,
                    prompt: a.prompt,
                    schedule: a.schedule,
                    timezone: a.timezone,
                    executor_profile: a.executor_profile,
                    use_worktree: a.use_worktree,
                    reuse_session: a.reuse_session,
                    session_id: a.session_id,
                    precheck_command: a.precheck_command,
                    precheck_timeout_secs: a.precheck_timeout_secs,
                    notify: a.notify,
                    missed_run_grace_minutes: a.missed_run_grace_minutes,
                    enabled: a.enabled,
                    completed: a.completed,
                    next_run_at: a.next_run_at,
                    created_at: a.created_at,
                    updated_at: a.updated_at,
                    last_run: a.last_run.map(run),
                    unread: a.unread,
                    session_ids: a.session_ids,
                },
                settings: AutomationSettings::default(),
            })
            .collect(),
        quiet_session_ids: list.quiet_session_ids,
        session_runs: list.session_runs.into_iter().map(run).collect(),
    }
}

/// The server settles a run's outcome shortly after its turn ends.
pub(crate) const SETTLE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
pub(crate) const SETTLE_ATTEMPTS: u32 = 20;
/// Runs starting and ending within this window share one refetch.
pub(crate) const REFRESH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(400);

/// What to do with a notification for a session's ended run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuietCheck {
    /// Tell the user.
    Tell,
    /// The run stays out of the inbox: say nothing.
    Quiet,
    /// The run's outcome is not settled yet: refresh and look again.
    Wait,
}

/// One token per session run state: it changes exactly when a run starts or
/// stops somewhere.
fn run_signature(tasks: &[Task]) -> u64 {
    let mut runs: Vec<_> = tasks
        .iter()
        .map(|task| (task.id, task.active_session_id))
        .collect();
    runs.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    runs.hash(&mut hasher);
    hasher.finish()
}

/// A refresh asked for while one is in flight runs once more after it, so the
/// last answer always reflects the last change.
#[derive(Debug, Default)]
pub(crate) struct RefreshGate {
    inflight: bool,
    again: bool,
}

impl RefreshGate {
    /// `true`: start a fetch now. `false`: one is in flight and will repeat.
    pub(crate) fn begin(&mut self) -> bool {
        if self.inflight {
            self.again = true;
            return false;
        }
        self.inflight = true;
        true
    }

    /// A fetch finished. `true`: fetch again, a change came in meanwhile.
    pub(crate) fn finish(&mut self) -> bool {
        if std::mem::take(&mut self.again) {
            return true;
        }
        self.inflight = false;
        false
    }
}

// -- Connector credentials ----------------------------------------------------

/// A saved credential the user removes by hand: a Slack workspace's Socket
/// Mode tokens, by the id the trigger uses. A webhook's signing key belongs
/// to its automation and goes with it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Connector {
    SlackWorkspace(String),
}

/// The Slack workspaces and webhook signing keys the server keeps for
/// automations, as it lists them. Secrets never come back; a key reads as
/// its id and the last four characters of its secret.
#[derive(Debug, Default)]
pub(crate) struct ConnectorCredentials {
    slack: Vec<AutomationSlackConnection>,
    webhook_keys: Vec<AutomationWebhookKey>,
    loaded: bool,
    /// Why the last fetch of the workspaces failed; the list before stays.
    slack_error: Option<String>,
    /// Credentials whose removal is in flight.
    removing: HashSet<Connector>,
    refresh: RefreshGate,
}

impl ConnectorCredentials {
    /// The first answer has arrived (or failed).
    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    /// Saved workspaces, by name.
    pub(crate) fn slack(&self) -> &[AutomationSlackConnection] {
        &self.slack
    }

    /// A saved workspace by its id.
    pub(crate) fn slack_connection(&self, workspace: &str) -> Option<&AutomationSlackConnection> {
        self.slack.iter().find(|each| each.workspace == workspace)
    }

    /// A saved signing key by its id.
    pub(crate) fn webhook_key(&self, key_id: &str) -> Option<&AutomationWebhookKey> {
        self.webhook_keys.iter().find(|key| key.key_id == key_id)
    }

    pub(crate) fn slack_error(&self) -> Option<&str> {
        self.slack_error.as_deref()
    }

    /// Takes the workspace a save answered with, before the refetch lists
    /// it: a dialog choosing it shows its name at once.
    pub(crate) fn record_slack(&mut self, connection: AutomationSlackConnection) {
        match self
            .slack
            .iter_mut()
            .find(|each| each.workspace == connection.workspace)
        {
            Some(each) => *each = connection,
            None => {
                self.slack.push(connection);
                sort_slack(&mut self.slack);
            }
        }
    }

    /// Takes one fetch's answers. Each list stands alone: a list that
    /// failed keeps what it showed, the other still updates.
    pub(crate) fn apply(
        &mut self,
        slack: Result<Vec<AutomationSlackConnection>, String>,
        webhook_keys: Result<Vec<AutomationWebhookKey>, String>,
    ) {
        self.loaded = true;
        match slack {
            Ok(mut slack) => {
                sort_slack(&mut slack);
                self.slack = slack;
                self.slack_error = None;
            }
            Err(error) => self.slack_error = Some(error),
        }
        // The keys only label a webhook's saved secret: a failed fetch
        // keeps the last ones.
        if let Ok(mut keys) = webhook_keys {
            keys.sort_by(|a, b| a.key_id.cmp(&b.key_id));
            self.webhook_keys = keys;
        }
    }

    pub(crate) fn refresh_gate(&mut self) -> &mut RefreshGate {
        &mut self.refresh
    }

    /// Marks a removal as started; `false` if it already is.
    pub(crate) fn begin_removal(&mut self, connector: Connector) -> bool {
        self.removing.insert(connector)
    }

    pub(crate) fn finish_removal(&mut self, connector: &Connector) {
        self.removing.remove(connector);
    }

    pub(crate) fn removing(&self, connector: &Connector) -> bool {
        self.removing.contains(connector)
    }
}

/// When a credential last let an event in: `最終受信 12分前`, `Last received
/// 12m ago`, or that nothing has arrived yet.
pub(crate) fn last_received_label(
    last_received_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    locale: Locale,
) -> String {
    let ja = locale == Locale::Ja;
    match last_received_at {
        None if ja => "まだ受信していません".into(),
        None => "Nothing received yet".into(),
        Some(at) if ja => format!("最終受信 {}", crate::issues::updated_label(at, now, locale)),
        Some(at) => match backend_protocol::relative_time(at, now).as_str() {
            "now" => "Last received just now".into(),
            ago => format!("Last received {ago} ago"),
        },
    }
}

/// What a workspace is called: the name Slack gave when it was connected,
/// or (connected before names were read) its id.
pub(crate) fn slack_workspace_name(connection: &AutomationSlackConnection) -> &str {
    connection
        .workspace_name
        .as_deref()
        .unwrap_or(&connection.workspace)
}

/// Workspaces in the order they are offered: by name.
fn sort_slack(slack: &mut [AutomationSlackConnection]) {
    slack.sort_by(|a, b| {
        slack_workspace_name(a)
            .cmp(slack_workspace_name(b))
            .then_with(|| a.workspace.cmp(&b.workspace))
    });
}

/// A Slack workspace row's line in Settings › Connections: `Acme · Socket
/// Mode · まだ受信していません`. A workspace saved before the bot token was
/// required says it cannot reply.
pub(crate) fn slack_connection_line(
    connection: &AutomationSlackConnection,
    now: DateTime<Utc>,
    locale: Locale,
) -> String {
    let reply = match (connection.has_bot_token, locale == Locale::Ja) {
        (true, _) => "",
        (false, true) => " · 返信用 Bot Token なし",
        (false, false) => " · No bot token for replies",
    };
    format!(
        "{} · Socket Mode{reply} · {}",
        slack_workspace_name(connection),
        last_received_label(connection.last_received_at, now, locale)
    )
}

#[cfg(test)]
mod tests {
    use super::super::list::tests::{automation, id, run};
    use super::*;

    fn list() -> ConfiguredAutomationList {
        configured(plain_list())
    }

    fn plain_list() -> AutomationList {
        let mut running = run();
        running.session_id = Some(id(102));
        running.outcome = AutomationOutcome::Running;
        let mut second = automation();
        second.id = id(2);
        second.session_id = Some(id(102));
        second.session_ids = vec![id(102)];
        second.enabled = false;
        AutomationList {
            automations: vec![automation(), second],
            quiet_session_ids: vec![id(101)],
            session_runs: vec![run(), running],
        }
    }

    #[test]
    fn a_list_answers_per_session_questions() {
        let mut state = AutomationsState::default();
        assert!(!state.loaded());
        state.apply(list());
        assert!(state.loaded());
        assert_eq!(state.for_session(id(101)).map(|a| a.id), Some(id(1)));
        assert_eq!(state.for_session(id(102)).map(|a| a.id), Some(id(2)));
        assert_eq!(state.for_session(id(999)), None);
        assert_eq!(
            state.run_for_session(id(102)).unwrap().outcome,
            AutomationOutcome::Running
        );
        assert!(state.is_quiet(id(101)));
        assert!(!state.is_quiet(id(102)));
        assert_eq!(state.enabled_count(), 1);
    }

    #[test]
    fn the_revision_moves_only_when_the_automations_change() {
        let mut state = AutomationsState::default();
        let initial = state.revision();
        state.apply(list());
        let loaded = state.revision();
        assert_ne!(loaded, initial, "the first answer is a change");
        state.apply(list());
        state.fail("offline".into());
        assert_eq!(state.revision(), loaded, "the same list again");
        let mut renamed = plain_list();
        renamed.automations[0].name = "Renamed".into();
        state.apply(configured(renamed.clone()));
        let renamed_revision = state.revision();
        assert_ne!(renamed_revision, loaded);
        let mut retriggered = configured(renamed);
        retriggered.automations[0].settings.trigger =
            backend_protocol::AutomationTrigger::Webhook {
                key_id: "sentry".into(),
                payload_pointer: String::new(),
            };
        state.apply(retriggered);
        assert_ne!(
            state.revision(),
            renamed_revision,
            "a new trigger is a change"
        );
    }

    #[test]
    fn an_external_runs_origin_is_kept_and_its_latest_status_wins() {
        let origin = |status| backend_protocol::AutomationOrigin {
            trigger: backend_protocol::AutomationTrigger::Webhook {
                key_id: "sentry".into(),
                payload_pointer: String::new(),
            },
            author: "sentry".into(),
            channel: "sentry".into(),
            thread_url: String::new(),
            max_minutes: 30,
            max_turns: 40,
            require_approval_for_external_writes: true,
            status,
        };
        let mut held = list();
        held.automations[0]
            .automation
            .last_run
            .as_mut()
            .unwrap()
            .external = Some(origin(backend_protocol::IntakeStatus::AccessPending));
        let mut state = AutomationsState::default();
        state.apply(held);
        let run = state.automations()[0].last_run.as_ref().unwrap().id;
        assert_eq!(
            state.origin(run).map(|origin| origin.status),
            Some(backend_protocol::IntakeStatus::AccessPending)
        );
        let runs = state.record_runs(vec![IntakeRun {
            run: state.automations()[0].last_run.clone().unwrap(),
            external: Some(origin(backend_protocol::IntakeStatus::Admitted)),
        }]);
        assert_eq!(runs[0].id, run);
        assert_eq!(
            state.origin(run).map(|origin| origin.status),
            Some(backend_protocol::IntakeStatus::Admitted)
        );
        assert!(state.settings(id(1)).unwrap().trigger.is_schedule());
        assert!(state.origin(id(999)).is_none());
    }

    #[test]
    fn a_failed_refresh_keeps_the_last_list() {
        let mut state = AutomationsState::default();
        state.apply(list());
        state.fail("offline".into());
        assert_eq!(state.error(), Some("offline"));
        assert_eq!(state.automations().len(), 2);
        state.apply(list());
        assert_eq!(state.error(), None);
    }

    #[test]
    fn a_refresh_asked_for_in_flight_runs_once_more_after_it() {
        let mut gate = RefreshGate::default();
        assert!(gate.begin());
        assert!(!gate.begin());
        assert!(!gate.begin());
        assert!(gate.finish(), "the queued requests collapse into one");
        assert!(!gate.finish());
        assert!(gate.begin(), "a request after the last fetch starts anew");
    }

    #[test]
    fn a_run_that_ended_is_told_unless_it_stays_quiet() {
        let mut state = AutomationsState::default();
        assert!(state.tells_at_once(), "no automations: nothing to wait for");
        state.apply(list());
        assert!(!state.tells_at_once());
        assert_eq!(state.quiet_check(id(101), 1), QuietCheck::Quiet);
        assert_eq!(state.quiet_check(id(555), 1), QuietCheck::Tell);
        assert_eq!(state.quiet_check(id(102), 1), QuietCheck::Wait);
        assert_eq!(
            state.quiet_check(id(102), SETTLE_ATTEMPTS),
            QuietCheck::Tell,
            "a run that never settles is told rather than lost"
        );
    }

    #[test]
    fn a_read_mark_is_sent_once_and_again_after_a_failure() {
        let mut state = AutomationsState::default();
        assert!(state.begin_read("a:1"));
        assert!(!state.begin_read("a:1"));
        state.forget_read("a:1");
        assert!(state.begin_read("a:1"));
    }

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn a_slack_row_names_its_workspace_and_when_it_last_received() {
        let now = at("2026-12-28T12:00:00Z");
        let slack = AutomationSlackConnection {
            workspace: "T04DEMO001".into(),
            workspace_name: Some("Acme".into()),
            has_bot_token: true,
            last_received_at: None,
        };
        assert_eq!(
            slack_connection_line(&slack, now, Locale::Ja),
            "Acme · Socket Mode · まだ受信していません"
        );
        let legacy = AutomationSlackConnection {
            workspace_name: None,
            has_bot_token: false,
            last_received_at: Some(at("2026-12-28T11:48:00Z")),
            ..slack
        };
        assert_eq!(
            slack_connection_line(&legacy, now, Locale::En),
            "T04DEMO001 · Socket Mode · No bot token for replies · Last received 12m ago",
            "a workspace saved before names were read shows its id"
        );
        assert_eq!(
            last_received_label(Some(now), now, Locale::En),
            "Last received just now"
        );
        assert_eq!(
            last_received_label(None, now, Locale::En),
            "Nothing received yet"
        );
    }

    fn connection(workspace: &str, name: Option<&str>) -> AutomationSlackConnection {
        AutomationSlackConnection {
            workspace: workspace.into(),
            workspace_name: name.map(str::to_owned),
            has_bot_token: true,
            last_received_at: None,
        }
    }

    #[test]
    fn each_connector_list_keeps_its_last_answer_on_failure() {
        let key = |id: &str| AutomationWebhookKey {
            key_id: id.into(),
            masked_secret: format!("****{id}"),
            last_received_at: None,
        };
        let mut credentials = ConnectorCredentials::default();
        assert!(!credentials.loaded());
        credentials.apply(
            Ok(vec![
                connection("T2", Some("Zeta")),
                connection("T1", Some("Acme")),
            ]),
            Ok(vec![key("hook-b"), key("hook-a")]),
        );
        let names = |c: &ConnectorCredentials| {
            c.slack()
                .iter()
                .map(|each| slack_workspace_name(each).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&credentials), ["Acme", "Zeta"], "offered by name");
        assert_eq!(
            credentials.webhook_key("hook-a").unwrap().masked_secret,
            "****hook-a"
        );
        credentials.apply(Err("offline".into()), Err("offline".into()));
        assert_eq!(credentials.slack_error(), Some("offline"));
        assert_eq!(names(&credentials), ["Acme", "Zeta"]);
        assert!(credentials.webhook_key("hook-b").is_some());
        let acme = Connector::SlackWorkspace("T1".into());
        assert!(credentials.begin_removal(acme.clone()));
        assert!(!credentials.begin_removal(acme.clone()));
        assert!(credentials.removing(&acme));
        credentials.finish_removal(&acme);
        assert!(!credentials.removing(&acme));
        credentials.apply(Ok(Vec::new()), Ok(Vec::new()));
        assert_eq!(credentials.slack_error(), None);
        assert!(credentials.webhook_key("hook-a").is_none());
    }

    #[test]
    fn a_saved_workspace_is_listed_from_the_saves_answer_before_the_refetch() {
        let mut credentials = ConnectorCredentials::default();
        credentials.apply(Ok(vec![connection("T2", Some("Zeta"))]), Ok(Vec::new()));
        credentials.record_slack(connection("T04DEMO001", Some("Acme")));
        assert_eq!(
            credentials
                .slack_connection("T04DEMO001")
                .map(slack_workspace_name),
            Some("Acme")
        );
        assert_eq!(credentials.slack()[0].workspace, "T04DEMO001");
        credentials.record_slack(connection("T2", Some("Zeta Inc")));
        assert_eq!(credentials.slack().len(), 2, "a reconnect replaces its row");
        assert_eq!(
            credentials.slack_connection("T2").map(slack_workspace_name),
            Some("Zeta Inc")
        );
    }
}
