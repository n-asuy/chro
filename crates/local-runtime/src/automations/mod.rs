//! Scheduled automations: a prompt chro sends to an agent on a schedule.
//!
//! Each occurrence becomes a turn in a session, through the same send path a
//! person uses. The automation's own session is reused by default, so its runs
//! accumulate in one conversation. A run's outcome is read from the agent's
//! last reply: chro asks it to answer `NO_REPORT` when there is nothing worth
//! reading, and only runs that report (or fail) reach the inbox.

mod guard;
mod intake;
pub mod schedule;
pub use intake::{
    install_slack_connector, slack_credentials_changed, AutomationEvent, SlackConnector,
};
use server_contract::{AutomationSafetyPolicy, AutomationSettings, AutomationTrigger as Trigger};

use std::{
    collections::{HashMap, HashSet},
    process::Stdio,
    time::Duration as StdDuration,
};

use chrono::{DateTime, Duration, Utc};
use db::{
    models::{
        Automation, AutomationNotify, AutomationOutcome, AutomationRun, AutomationTrigger,
        ProjectRecord, TaskRecord, TaskRun,
    },
    types::RunStatus,
};
use futures::StreamExt;
use log_types::{fold_conversation_patches, LogEntry, NormalizedEntryType};
use serde::{Deserialize, Serialize};
use server_contract::ExecutorProfileId;
use tokio::{io::AsyncReadExt, process::Command};
use tracing::{info, warn};
use uuid::Uuid;

pub use schedule::{parse_timezone, Rule, Schedule, ScheduleError};

use crate::{
    tasks::{MessageOptions, SendTaskMessageParams, TaskMessageMode, TaskService},
    LocalRuntime, RuntimeError, SendOutcome, WhenBusy,
};

/// The reply that marks a run with nothing to report.
pub const NO_REPORT: &str = "NO_REPORT";

/// Tells the agent to do the work anew, since a session it continues holds the
/// results of earlier runs, and how to say a run was quiet.
const REPORT_INSTRUCTION: &str = "Scheduled run. Do the work again now, checking the current state yourself: what earlier runs in this conversation found may have changed. Only if, having done that, there is nothing worth reporting, reply with exactly NO_REPORT and nothing else.";

const DEFAULT_GRACE_MINUTES: i64 = 720;
const DEFAULT_PRECHECK_TIMEOUT_SECS: i64 = 60;
const MAX_PRECHECK_TIMEOUT_SECS: i64 = 600;
const PRECHECK_OUTPUT_LIMIT: usize = 4096;
const RUN_HISTORY_LIMIT: i64 = 50;
const NAME_LIMIT: usize = 60;
/// How long settling waits for a finished run's log to close.
const LOG_SETTLE_TIMEOUT: StdDuration = StdDuration::from_secs(15);

#[derive(Debug, Clone, Serialize)]
pub struct AutomationView {
    #[serde(flatten)]
    pub settings: AutomationSettings,
    pub id: Uuid,
    pub project_id: Uuid,
    pub project_name: String,
    pub name: String,
    pub prompt: String,
    pub schedule: Schedule,
    pub timezone: String,
    pub executor_profile: Option<ExecutorProfileId>,
    pub use_worktree: bool,
    pub reuse_session: bool,
    pub session_id: Option<Uuid>,
    pub precheck_command: Option<String>,
    pub precheck_timeout_secs: i64,
    pub notify: AutomationNotify,
    pub missed_run_grace_minutes: i64,
    pub enabled: bool,
    pub completed: bool,
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_run: Option<AutomationRun>,
    pub unread: bool,
    pub session_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AutomationList {
    pub automations: Vec<AutomationView>,
    /// Sessions whose latest turn was an automation run that does not reach
    /// the inbox under its automation's `notify`. The app treats them as read.
    pub quiet_session_ids: Vec<Uuid>,
    /// The latest run of each session an automation ran in: what that
    /// session's card shows, whatever the automation did since elsewhere.
    pub session_runs: Vec<AutomationRun>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AutomationDetail {
    pub automation: AutomationView,
    pub runs: Vec<AutomationRun>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateAutomation {
    pub project_id: Uuid,
    pub prompt: String,
    pub schedule: Schedule,
    pub timezone: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub executor_profile: Option<ExecutorProfileId>,
    #[serde(default)]
    pub use_worktree: Option<bool>,
    #[serde(default)]
    pub reuse_session: Option<bool>,
    /// Continue this existing session; implies `reuse_session`.
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub precheck_command: Option<String>,
    #[serde(default)]
    pub precheck_timeout_secs: Option<i64>,
    #[serde(default)]
    pub notify: Option<AutomationNotify>,
    #[serde(default)]
    pub missed_run_grace_minutes: Option<i64>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// A partial change. `executor_profile` and `precheck_command` take an
/// explicit `null` to clear them.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateAutomation {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub executor_profile: Option<Option<ExecutorProfileId>>,
    #[serde(default)]
    pub use_worktree: Option<bool>,
    #[serde(default)]
    pub reuse_session: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    pub precheck_command: Option<Option<String>>,
    #[serde(default)]
    pub precheck_timeout_secs: Option<i64>,
    #[serde(default)]
    pub notify: Option<AutomationNotify>,
    #[serde(default)]
    pub missed_run_grace_minutes: Option<i64>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn invalid(err: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::Invalid(err.to_string())
}

fn trimmed(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// The name an automation gets when none is given: its prompt's first line.
/// The prompt as the agent gets it. The instruction travels in a context block,
/// which every surface leaves out of what it shows as the request. A slash
/// command only works as the first thing in a prompt, so there it follows.
fn scheduled_prompt(prompt: &str) -> String {
    let block = format!("<context>\n{REPORT_INSTRUCTION}\n</context>");
    if prompt.trim_start().starts_with('/') {
        format!("{prompt}\n\n{block}")
    } else {
        format!("{block}\n\n{prompt}")
    }
}

fn default_name(prompt: &str) -> String {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut name: String = line.chars().take(NAME_LIMIT).collect();
    if line.chars().count() > NAME_LIMIT {
        name.push('…');
    }
    name
}

/// Whether the agent's reply marks the run as having nothing to report.
/// Tolerates the decoration models put around a bare token.
pub fn is_no_report(reply: &str) -> bool {
    let token = reply
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '*' | '"' | '\'' | '.' | '。' | '_' | ' '));
    token.eq_ignore_ascii_case("NO_REPORT") || token.eq_ignore_ascii_case("NO REPORT")
}

/// The IANA name of this machine's time zone: `TZ` when it names one, else
/// the zone `/etc/localtime` links to, else UTC.
pub fn local_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let tz = tz.trim_start_matches(':');
        if parse_timezone(tz).is_ok() {
            return tz.to_string();
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let path = target.to_string_lossy();
        if let Some((_, name)) = path.split_once("zoneinfo/") {
            if parse_timezone(name).is_ok() {
                return name.to_string();
            }
        }
    }
    "UTC".to_string()
}

fn compute_next(
    automation: &Automation,
    after: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, RuntimeError> {
    let rule = Rule::parse(&automation.rrule).map_err(invalid)?;
    let tz = parse_timezone(&automation.timezone).map_err(invalid)?;
    Ok(rule.next_after(automation.dtstart, tz, after))
}

/// How a claimed occurrence went.
enum Started {
    /// The session and task run of the turn it started.
    Turn(Uuid, Uuid),
    Skipped(AutomationOutcome, String),
}

pub struct AutomationService<'a> {
    runtime: &'a LocalRuntime,
}

impl<'a> AutomationService<'a> {
    pub fn new(runtime: &'a LocalRuntime) -> Self {
        Self { runtime }
    }

    fn pool(&self) -> &'a sqlx::Pool<sqlx::Sqlite> {
        self.runtime.db().pool()
    }

    fn tasks(&self) -> TaskService<'a> {
        TaskService::new(self.runtime)
    }

    /// Tell every open window to refetch: automations also change from the
    /// CLI and from other windows, which no task feed reports.
    fn announce_change(&self) {
        self.runtime
            .events()
            .emit_ui_event(log_types::UiEventKind::AutomationsChanged, None);
    }

    // ----- reading ------------------------------------------------------

    pub async fn list(&self) -> Result<AutomationList, RuntimeError> {
        let automations = Automation::list(self.pool()).await?;
        let runs = AutomationRun::list_all(self.pool()).await?;
        let projects: HashMap<Uuid, String> = ProjectRecord::list_all(self.pool())
            .await?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        let mut by_automation: HashMap<Uuid, Vec<&AutomationRun>> = HashMap::new();
        for run in &runs {
            by_automation
                .entry(run.automation_id)
                .or_default()
                .push(run);
        }
        // `runs` is newest first, so the first run seen per session is its
        // latest. Skipped occurrences have no turn and no session.
        let mut seen = HashSet::new();
        let session_runs: Vec<AutomationRun> = runs
            .iter()
            .filter(|run| run.task_run_id.is_some())
            .filter(|run| run.session_id.is_some_and(|id| seen.insert(id)))
            .cloned()
            .collect();
        let notify_of: HashMap<Uuid, AutomationNotify> =
            automations.iter().map(|a| (a.id, a.notify)).collect();

        let mut configs = self.settings_map().await?;
        let views = automations
            .iter()
            .map(|a| {
                let runs = by_automation.get(&a.id).map(Vec::as_slice).unwrap_or(&[]);
                view(
                    a,
                    projects.get(&a.project_id).cloned(),
                    runs,
                    configs.remove(&a.id).unwrap_or_default(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(AutomationList {
            automations: views,
            quiet_session_ids: self.quiet_sessions(&session_runs, &notify_of).await?,
            session_runs,
        })
    }

    /// Sessions whose latest turn is an automation run kept out of the inbox.
    async fn quiet_sessions(
        &self,
        session_runs: &[AutomationRun],
        notify_of: &HashMap<Uuid, AutomationNotify>,
    ) -> Result<Vec<Uuid>, RuntimeError> {
        let mut quiet = Vec::new();
        for run in session_runs {
            let Some(session_id) = run.session_id else {
                continue;
            };
            let Some(notify) = notify_of.get(&run.automation_id) else {
                continue;
            };
            if !run.outcome.is_final() || reaches_inbox(run, *notify) {
                continue;
            }
            let newest_turn: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM task_runs WHERE task_id = ? \
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            )
            .bind(session_id)
            .fetch_optional(self.pool())
            .await?;
            // A turn someone sent after the run is theirs, not the automation's.
            if newest_turn == run.task_run_id {
                quiet.push(session_id);
            }
        }
        quiet.sort();
        Ok(quiet)
    }

    pub async fn detail(&self, id: Uuid) -> Result<AutomationDetail, RuntimeError> {
        let automation = self.get(id).await?;
        let runs = AutomationRun::list_by_automation(self.pool(), id, RUN_HISTORY_LIMIT).await?;
        let refs: Vec<&AutomationRun> = runs.iter().collect();
        let project = ProjectRecord::get(self.pool(), automation.project_id)
            .await
            .ok();
        Ok(AutomationDetail {
            automation: view(
                &automation,
                project.map(|p| p.name),
                &refs,
                self.settings(id).await?,
            )?,
            runs,
        })
    }

    async fn get(&self, id: Uuid) -> Result<Automation, RuntimeError> {
        Automation::find(self.pool(), id)
            .await?
            .ok_or(RuntimeError::NotFound("automation"))
    }

    async fn view_of(&self, id: Uuid) -> Result<AutomationView, RuntimeError> {
        Ok(self.detail(id).await?.automation)
    }

    // ----- writing ------------------------------------------------------

    pub async fn create(&self, input: CreateAutomation) -> Result<AutomationView, RuntimeError> {
        self.create_configured(input, AutomationSettings::default())
            .await
    }

    pub async fn create_configured(
        &self,
        input: CreateAutomation,
        settings: AutomationSettings,
    ) -> Result<AutomationView, RuntimeError> {
        intake::validate(&settings)?;
        let external = !settings.trigger.is_schedule();
        if external && (input.session_id.is_some() || input.precheck_command.is_some()) {
            return Err(invalid(
                "external triggers cannot attach to arbitrary sessions or run prechecks",
            ));
        }
        let prompt = input.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(invalid("prompt must not be empty"));
        }
        ProjectRecord::get(self.pool(), input.project_id)
            .await
            .map_err(|_| RuntimeError::NotFound("project"))?;
        parse_timezone(&input.timezone).map_err(invalid)?;
        if let Some(session_id) = input.session_id {
            let session = TaskRecord::find_by_id(self.pool(), session_id)
                .await?
                .ok_or(RuntimeError::NotFound("session"))?;
            if session.project_id != input.project_id {
                return Err(invalid("the session belongs to another project"));
            }
        }
        let now = Utc::now();
        let (rule, dtstart) = input.schedule.to_rule(now).map_err(invalid)?;
        let mut automation = Automation {
            id: Uuid::new_v4(),
            project_id: input.project_id,
            name: trimmed(input.name).unwrap_or_else(|| default_name(&prompt)),
            prompt,
            rrule: rule.to_text(),
            dtstart,
            timezone: input.timezone.trim().to_string(),
            executor_profile: encode_profile(input.executor_profile.as_ref())?,
            use_worktree: input.use_worktree.unwrap_or(true),
            reuse_session: !external
                && (input.session_id.is_some() || input.reuse_session.unwrap_or(true)),
            session_id: input.session_id,
            precheck_command: trimmed(input.precheck_command),
            precheck_timeout_secs: precheck_timeout(input.precheck_timeout_secs)?,
            notify: input.notify.unwrap_or(AutomationNotify::Reported),
            missed_run_grace_minutes: grace(input.missed_run_grace_minutes)?,
            enabled: input.enabled.unwrap_or(true),
            completed: false,
            next_run_at: None,
            created_at: now,
            updated_at: now,
        };
        if !external {
            automation.next_run_at = compute_next(&automation, now)?;
        }
        if !external && automation.next_run_at.is_none() {
            return Err(invalid("the schedule has no run in the future"));
        }
        let config = external
            .then(|| serde_json::to_string(&settings))
            .transpose()
            .map_err(invalid)?;
        automation
            .insert_configured(self.pool(), config.as_deref())
            .await?;
        info!(automation_id = %automation.id, next = ?automation.next_run_at, "automation created");
        self.announce_change();
        self.view_of(automation.id).await
    }

    pub async fn update(
        &self,
        id: Uuid,
        input: UpdateAutomation,
    ) -> Result<AutomationView, RuntimeError> {
        self.update_configured(id, input, None, None).await
    }

    pub async fn update_configured(
        &self,
        id: Uuid,
        input: UpdateAutomation,
        trigger: Option<Trigger>,
        safety: Option<AutomationSafetyPolicy>,
    ) -> Result<AutomationView, RuntimeError> {
        let mut a = self.get(id).await?;
        let mut settings = self.settings(id).await?;
        let changed = trigger.is_some() || safety.is_some();
        if let Some(trigger) = trigger {
            settings.trigger = trigger;
        }
        if let Some(safety) = safety {
            settings.safety = safety;
        }
        intake::validate(&settings)?;
        let external = !settings.trigger.is_schedule();
        let now = Utc::now();
        let mut reschedule = changed;
        if let Some(name) = input.name {
            a.name = name.trim().to_string();
            if a.name.is_empty() {
                return Err(invalid("name must not be empty"));
            }
        }
        if let Some(prompt) = input.prompt {
            a.prompt = prompt.trim().to_string();
            if a.prompt.is_empty() {
                return Err(invalid("prompt must not be empty"));
            }
        }
        if let Some(timezone) = input.timezone {
            parse_timezone(&timezone).map_err(invalid)?;
            a.timezone = timezone.trim().to_string();
            reschedule = true;
        }
        if let Some(schedule) = input.schedule {
            let (rule, dtstart) = schedule.to_rule(now).map_err(invalid)?;
            a.rrule = rule.to_text();
            a.dtstart = dtstart;
            a.completed = false;
            reschedule = true;
        }
        if let Some(profile) = input.executor_profile {
            a.executor_profile = encode_profile(profile.as_ref())?;
        }
        if let Some(use_worktree) = input.use_worktree {
            a.use_worktree = use_worktree;
        }
        if let Some(reuse) = input.reuse_session {
            a.reuse_session = reuse;
        }
        if let Some(command) = input.precheck_command {
            a.precheck_command = trimmed(command);
        }
        if let Some(timeout) = input.precheck_timeout_secs {
            a.precheck_timeout_secs = precheck_timeout(Some(timeout))?;
        }
        if let Some(notify) = input.notify {
            a.notify = notify;
        }
        if let Some(minutes) = input.missed_run_grace_minutes {
            a.missed_run_grace_minutes = grace(Some(minutes))?;
        }
        if let Some(enabled) = input.enabled {
            // Resuming counts from now: the occurrences missed while paused
            // are not owed.
            reschedule |= enabled && !a.enabled;
            a.enabled = enabled;
        }
        if external {
            a.reuse_session = false;
            if a.precheck_command.is_some() {
                return Err(invalid("external triggers cannot run prechecks"));
            }
        }
        a.next_run_at = if reschedule && !external && (!a.completed || changed) {
            let next = compute_next(&a, now)?;
            if next.is_none() {
                return Err(invalid("the schedule has no run in the future"));
            }
            next
        } else {
            None
        };
        let config = changed
            .then(|| serde_json::to_string(&settings))
            .transpose()
            .map_err(invalid)?;
        a.save_configured(
            self.pool(),
            config.as_deref(),
            reschedule && (!a.completed || changed),
        )
        .await?;
        self.announce_change();
        self.view_of(id).await
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), RuntimeError> {
        if !Automation::delete(self.pool(), id).await? {
            return Err(RuntimeError::NotFound("automation"));
        }
        self.announce_change();
        Ok(())
    }

    pub async fn mark_read(&self, id: Uuid) -> Result<AutomationView, RuntimeError> {
        self.get(id).await?;
        AutomationRun::mark_all_read(self.pool(), id).await?;
        self.announce_change();
        self.view_of(id).await
    }

    /// Run the automation now, outside its schedule. Skips the precheck: this
    /// is how people test one. The schedule is unchanged.
    pub async fn run_now(&self, id: Uuid) -> Result<AutomationRun, RuntimeError> {
        let a = self.get(id).await?;
        self.ensure_schedule(id).await?;
        self.settle_running().await?;
        self.start_occurrence(&a, Utc::now(), AutomationTrigger::Manual)
            .await
    }

    // ----- scheduling ---------------------------------------------------

    /// Start every automation whose next occurrence is due, side by side: a
    /// slow precheck or a broken automation holds back no other.
    pub async fn tick(&self, now: DateTime<Utc>) -> Result<(), RuntimeError> {
        self.settle_running().await?;
        let due = Automation::list_scheduled(self.pool())
            .await?
            .into_iter()
            .filter_map(|a| Some((a.next_run_at.filter(|at| *at <= now)?, a)));
        futures::future::join_all(due.map(|(due, a)| async move {
            if let Err(err) = self.fire(&a, due, now).await {
                warn!(automation_id = %a.id, error = %err, "automation run failed to start");
            }
        }))
        .await;
        Ok(())
    }

    async fn fire(
        &self,
        a: &Automation,
        due: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        // Claim first: whatever happens to this occurrence, it is never
        // started twice. Occurrences missed together collapse into this one.
        if !Automation::claim(self.pool(), a.id, due, compute_next(a, now)?).await? {
            return Ok(());
        }
        let late = now - due;
        if late > Duration::minutes(a.missed_run_grace_minutes) {
            let mut run = AutomationRun::new(
                a.id,
                due,
                AutomationTrigger::Schedule,
                AutomationOutcome::SkippedMissed,
            );
            run.detail = Some(format!("{} minutes late", late.num_minutes()));
            run.insert(self.pool()).await?;
            return Ok(());
        }
        self.start_occurrence(a, due, AutomationTrigger::Schedule)
            .await?;
        Ok(())
    }

    /// Start one occurrence and record it. Returns the recorded run, which is
    /// a skip when the occurrence did not start a turn.
    async fn start_occurrence(
        &self,
        a: &Automation,
        scheduled_for: DateTime<Utc>,
        trigger: AutomationTrigger,
    ) -> Result<AutomationRun, RuntimeError> {
        let mut run = AutomationRun::new(a.id, scheduled_for, trigger, AutomationOutcome::Running);
        if !run.insert_unless_running(self.pool()).await? {
            let skipped = AutomationRun::new(
                a.id,
                scheduled_for,
                trigger,
                AutomationOutcome::SkippedOverlap,
            );
            skipped.insert(self.pool()).await?;
            return Ok(skipped);
        }
        // From here the running row is this occurrence's: every way out
        // settles it or hands it to the turn it started.
        let (outcome, detail) = match self.start_claimed(a, &run).await {
            Ok(Started::Turn(session_id, task_run_id)) => {
                AutomationRun::mark_started(self.pool(), run.id, session_id, task_run_id).await?;
                run.session_id = Some(session_id);
                run.task_run_id = Some(task_run_id);
                info!(automation_id = %a.id, %session_id, %task_run_id, "automation run started");
                // A turn can end before its run row knows it; settle it here
                // so the run never stays marked running.
                self.settle_run(task_run_id).await?;
                return Ok(run);
            }
            Ok(Started::Skipped(outcome, detail)) => (outcome, Some(detail)),
            Err(RuntimeError::SessionBusy) => (
                AutomationOutcome::SkippedOverlap,
                Some("the session was busy".to_string()),
            ),
            Err(err) => (AutomationOutcome::Failed, Some(err.to_string())),
        };
        AutomationRun::finish(self.pool(), run.id, outcome, detail.as_deref()).await?;
        run.outcome = outcome;
        run.detail = detail;
        run.finished_at = Some(Utc::now());
        Ok(run)
    }

    async fn start_claimed(
        &self,
        a: &Automation,
        run: &AutomationRun,
    ) -> Result<Started, RuntimeError> {
        if let (AutomationTrigger::Schedule, Some(command)) = (run.trigger, &a.precheck_command) {
            let project = ProjectRecord::get(self.pool(), a.project_id).await?;
            self.review_precheck(a, command).await?;
            if let Err(detail) =
                precheck(command, &project.git_repo_path, a.precheck_timeout_secs).await
            {
                return Ok(Started::Skipped(AutomationOutcome::SkippedPrecheck, detail));
            }
        }
        // The precheck can take minutes; run what the automation says now,
        // and nothing for one deleted meanwhile.
        let a = self.get(a.id).await?;
        self.ensure_schedule(a.id).await?;
        let session = match (a.reuse_session, a.session_id) {
            (true, Some(id)) => TaskRecord::find_by_id(self.pool(), id).await?,
            _ => None,
        };
        let (session_id, task_run_id) = self
            .start_turn(&a, session, scheduled_prompt(&a.prompt))
            .await?;
        Ok(Started::Turn(session_id, task_run_id))
    }

    async fn start_turn(
        &self,
        a: &Automation,
        session: Option<TaskRecord>,
        prompt: String,
    ) -> Result<(Uuid, Uuid), RuntimeError> {
        let profile = decode_profile(a.executor_profile.as_deref())?;
        let tasks = self.tasks();
        let session_id = match session {
            Some(session) => session.id,
            None => {
                let task = tasks
                    .create_task(a.project_id, Some(a.name.clone()), None, None, Vec::new())
                    .await?;
                tasks.update_task_title(task.id, a.name.clone()).await?;
                if a.reuse_session {
                    Automation::bind_session(self.pool(), a.id, task.id).await?;
                }
                task.id
            }
        };
        let options = MessageOptions {
            mode: TaskMessageMode::Automation,
            executor_profile_id: profile,
            use_worktree: Some(a.use_worktree),
            ..MessageOptions::default()
        };
        match tasks
            .deliver(
                SendTaskMessageParams {
                    task_id: session_id,
                    prompt,
                    options,
                },
                WhenBusy::Refuse,
            )
            .await?
        {
            SendOutcome::Started(start) => Ok((session_id, start.execution.task_run.id)),
            SendOutcome::Queued { .. } => Err(RuntimeError::SessionBusy),
        }
    }

    /// Record the outcome of the automation run behind `task_run_id`, if any,
    /// once its turn has ended. Safe to call repeatedly.
    pub async fn settle_run(&self, task_run_id: Uuid) -> Result<(), RuntimeError> {
        let Some(run) = AutomationRun::find_by_task_run(self.pool(), task_run_id).await? else {
            return Ok(());
        };
        if run.outcome.is_final() {
            return Ok(());
        }
        let turn = TaskRun::get(self.pool(), task_run_id).await?;
        let (outcome, detail) = match turn.status {
            RunStatus::Pending | RunStatus::Running => return Ok(()),
            RunStatus::Completed => match self.final_reply(task_run_id).await {
                Some(reply) if is_no_report(&reply) => (AutomationOutcome::NoReport, None),
                _ => (AutomationOutcome::Reported, None),
            },
            RunStatus::Failed => (
                AutomationOutcome::Failed,
                Some("the turn failed".to_string()),
            ),
            RunStatus::Cancelled => (
                AutomationOutcome::Failed,
                Some("the turn was stopped".to_string()),
            ),
        };
        // A cloud result kept aside waits for a person, so a quiet run is not
        // quiet: until someone chooses, the session takes no further turn.
        let waiting = db::models::CloudTurn::find(self.pool(), task_run_id)
            .await?
            .is_some_and(|turn| turn.outcome == db::models::CloudTurnOutcome::Diverged);
        let (outcome, detail) = if waiting && outcome == AutomationOutcome::NoReport {
            (
                AutomationOutcome::Reported,
                Some("the cloud result waits for your choice".to_string()),
            )
        } else {
            (outcome, detail)
        };
        if AutomationRun::finish(self.pool(), run.id, outcome, detail.as_deref()).await? {
            info!(automation_id = %run.automation_id, %task_run_id, ?outcome, "automation run settled");
        }
        Ok(())
    }

    /// Settle runs whose turn has ended without its end being seen: the app
    /// quit, or the turn was stopped in a way that skips settlement.
    async fn settle_running(&self) -> Result<(), RuntimeError> {
        for run in AutomationRun::list_running(self.pool()).await? {
            let Some(task_run_id) = run.task_run_id else {
                continue;
            };
            if let Err(err) = self.settle_run(task_run_id).await {
                warn!(run_id = %run.id, error = %err, "could not settle automation run");
            }
        }
        Ok(())
    }

    /// At startup: no run of an earlier process can still be on its way to a
    /// turn, so those without one ended with it.
    pub async fn recover(&self) -> Result<(), RuntimeError> {
        for run in AutomationRun::list_running(self.pool()).await? {
            if run.task_run_id.is_none() {
                AutomationRun::finish(
                    self.pool(),
                    run.id,
                    AutomationOutcome::Failed,
                    Some("the app stopped before the run started"),
                )
                .await?;
            }
        }
        self.settle_running().await
    }

    /// The agent's last reply in a finished turn, from the same normalized
    /// conversation the app renders, so it works for every agent.
    async fn final_reply(&self, task_run_id: Uuid) -> Option<String> {
        let stream = self.runtime.stream_logs(task_run_id).await.ok()?;
        let collect = stream
            .take_while(|entry| {
                futures::future::ready(!matches!(entry, Ok(LogEntry::Finished) | Err(_)))
            })
            .filter_map(|entry| async move {
                match entry {
                    Ok(LogEntry::JsonPatch(value)) => Some(value),
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        let patches = match tokio::time::timeout(LOG_SETTLE_TIMEOUT, collect).await {
            Ok(patches) => patches,
            Err(_) => {
                warn!(%task_run_id, "automation run log did not close; treating as reported");
                return None;
            }
        };
        fold_conversation_patches(&patches)
            .into_iter()
            .rev()
            .find(|entry| entry.entry_type == NormalizedEntryType::AssistantMessage)
            .map(|entry| entry.content)
    }
}

fn reaches_inbox(run: &AutomationRun, notify: AutomationNotify) -> bool {
    run.external
        .as_ref()
        .is_some_and(|origin| origin.status != server_contract::IntakeStatus::Admitted)
        || run.outcome.reaches_inbox(notify)
}

fn view(
    a: &Automation,
    project_name: Option<String>,
    runs: &[&AutomationRun],
    settings: AutomationSettings,
) -> Result<AutomationView, RuntimeError> {
    let rule = Rule::parse(&a.rrule).map_err(invalid)?;
    let last_run = runs.first().map(|r| (*r).clone());
    let unread = runs
        .iter()
        .any(|r| r.read_at.is_none() && reaches_inbox(r, a.notify));
    // Oldest first, so the last one is where it ran most recently.
    let mut session_ids: Vec<Uuid> = Vec::new();
    for id in runs
        .iter()
        .rev()
        .filter_map(|r| r.session_id)
        .chain(a.session_id)
    {
        session_ids.retain(|seen| *seen != id);
        session_ids.push(id);
    }
    Ok(AutomationView {
        settings,
        id: a.id,
        project_id: a.project_id,
        project_name: project_name.unwrap_or_default(),
        name: a.name.clone(),
        prompt: a.prompt.clone(),
        schedule: Schedule::from_rule(&rule, a.dtstart),
        timezone: a.timezone.clone(),
        executor_profile: decode_profile(a.executor_profile.as_deref())?,
        use_worktree: a.use_worktree,
        reuse_session: a.reuse_session,
        session_id: a.session_id,
        precheck_command: a.precheck_command.clone(),
        precheck_timeout_secs: a.precheck_timeout_secs,
        notify: a.notify,
        missed_run_grace_minutes: a.missed_run_grace_minutes,
        enabled: a.enabled,
        completed: a.completed,
        next_run_at: a.next_run_at,
        created_at: a.created_at,
        updated_at: a.updated_at,
        last_run,
        unread,
        session_ids,
    })
}

fn encode_profile(profile: Option<&ExecutorProfileId>) -> Result<Option<String>, RuntimeError> {
    profile
        .map(serde_json::to_string)
        .transpose()
        .map_err(|err| RuntimeError::Other(err.into()))
}

fn decode_profile(json: Option<&str>) -> Result<Option<ExecutorProfileId>, RuntimeError> {
    json.map(serde_json::from_str)
        .transpose()
        .map_err(|err| RuntimeError::Other(err.into()))
}

fn precheck_timeout(secs: Option<i64>) -> Result<i64, RuntimeError> {
    let secs = secs.unwrap_or(DEFAULT_PRECHECK_TIMEOUT_SECS);
    if !(1..=MAX_PRECHECK_TIMEOUT_SECS).contains(&secs) {
        return Err(invalid(format!(
            "precheck timeout must be 1 to {MAX_PRECHECK_TIMEOUT_SECS} seconds"
        )));
    }
    Ok(secs)
}

fn grace(minutes: Option<i64>) -> Result<i64, RuntimeError> {
    let minutes = minutes.unwrap_or(DEFAULT_GRACE_MINUTES);
    if minutes < 0 {
        return Err(invalid("missed-run grace must not be negative"));
    }
    Ok(minutes)
}

#[cfg(not(windows))]
fn shell(command: &str) -> Command {
    let mut shell = process::tokio_command("/bin/sh");
    shell.arg("-c").arg(command);
    shell
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    let mut shell = process::tokio_command("cmd");
    // cmd parses its own line; std's quoting would escape the quotes in it.
    shell.raw_arg("/C").raw_arg(command);
    shell
}

/// Run the precheck in the project's folder. `Ok` when it exits 0; otherwise
/// the reason and the tail of its output.
async fn precheck(command: &str, dir: &str, timeout_secs: i64) -> Result<(), String> {
    let mut shell = shell(command);
    shell
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = process::group(&mut shell)
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| format!("could not start the precheck: {err}"))?;
    let mut stdout = child.inner().stdout.take();
    let mut stderr = child.inner().stderr.take();
    let run = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (status, _, _) = tokio::join!(
            child.wait(),
            async {
                if let Some(s) = stdout.as_mut() {
                    let _ = s.read_to_end(&mut out).await;
                }
            },
            async {
                if let Some(s) = stderr.as_mut() {
                    let _ = s.read_to_end(&mut err).await;
                }
            }
        );
        out.extend_from_slice(&err);
        (status, out)
    };
    let finished = tokio::time::timeout(StdDuration::from_secs(timeout_secs as u64), run).await;
    match finished {
        Err(_) => {
            // The whole group: the shell's own children must not outlive it.
            let _ = child.kill().await;
            Err(format!("the precheck timed out after {timeout_secs} s"))
        }
        Ok((Err(err), _)) => Err(format!("the precheck failed to run: {err}")),
        Ok((Ok(status), _)) if status.success() => Ok(()),
        Ok((Ok(status), output)) => {
            let text = String::from_utf8_lossy(&output);
            let tail: String = {
                let chars: Vec<char> = text.trim().chars().collect();
                let start = chars.len().saturating_sub(PRECHECK_OUTPUT_LIMIT);
                chars[start..].iter().collect()
            };
            let code = status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "a signal".into());
            Err(if tail.is_empty() {
                format!("the precheck exited with {code}")
            } else {
                format!("the precheck exited with {code}: {tail}")
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_replies_are_recognised_with_decoration() {
        for reply in [
            "NO_REPORT",
            " no_report\n",
            "`NO_REPORT`",
            "**NO_REPORT**",
            "NO_REPORT.",
        ] {
            assert!(is_no_report(reply), "{reply:?}");
        }
        for reply in [
            "NO_REPORT: nothing changed but tokio moved",
            "Nothing new.",
            "",
        ] {
            assert!(!is_no_report(reply), "{reply:?}");
        }
    }

    #[test]
    fn the_report_instruction_leads_the_prompt_unless_it_is_a_slash_command() {
        let prompt = scheduled_prompt("check deps");
        assert!(prompt.starts_with("<context>\n"), "{prompt}");
        assert!(prompt.ends_with("</context>\n\ncheck deps"), "{prompt}");
        assert!(scheduled_prompt("/review main").starts_with("/review main\n\n<context>\n"));
    }

    #[test]
    fn names_default_to_the_first_line_of_the_prompt() {
        assert_eq!(default_name("\n  check deps \nthen report"), "check deps");
        let long = "x".repeat(80);
        assert_eq!(default_name(&long).chars().count(), NAME_LIMIT + 1);
    }

    #[tokio::test]
    async fn a_precheck_passes_on_zero_and_reports_its_output_otherwise() {
        let dir = std::env::temp_dir();
        let dir = dir.to_str().unwrap();
        assert!(precheck("true", dir, 5).await.is_ok());
        let err = precheck("echo nothing changed; exit 3", dir, 5)
            .await
            .unwrap_err();
        assert!(err.contains("exited with 3"), "{err}");
        assert!(err.contains("nothing changed"), "{err}");
        let err = precheck("sleep 5", dir, 1).await.unwrap_err();
        assert!(err.contains("timed out"), "{err}");
    }

    #[test]
    fn updates_tell_an_explicit_null_from_an_absent_field() {
        let cleared: UpdateAutomation =
            serde_json::from_str(r#"{"precheck_command": null}"#).unwrap();
        assert_eq!(cleared.precheck_command, Some(None));
        let untouched: UpdateAutomation = serde_json::from_str("{}").unwrap();
        assert_eq!(untouched.precheck_command, None);
    }
}
