//! The create/edit dialog's form state and its translation to and from the
//! contract. Every repeat kind and every trigger kind keeps its own fields,
//! so switching 毎日 → 毎週 → 毎日, or Slack → Webhook → Slack, does not lose
//! what the user typed. A webhook trigger carries its own signing secret,
//! generated with the form; the Slack connection form of Settings ›
//! Connections, whose workspaces the Slack trigger names, lives here too.

use backend_protocol::{
    Automation, AutomationNotify, AutomationPatch, AutomationSafetyPolicy, AutomationSchedule,
    AutomationSettings, AutomationTrigger, ConfiguredAutomation, CreateAutomationRequest,
    ExecutorProfileId, GithubAutomationEvent, Project, ProjectId, SaveAutomationSlackConnection,
    SaveAutomationWebhookKey, TaskId, UpdateAutomationRequest,
};
use chrono::{DateTime, NaiveDate, Utc};
use ui_core::i18n::Locale;

use super::format::{parse_timezone, zoned_parts, zoned_wall_time_to_utc};
use super::intake::TriggerKind;

/// Which repeat the form describes. `Unknown` is a kind from a newer server,
/// kept so that saving other fields leaves the schedule as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Repeat {
    Interval,
    Daily,
    Weekdays,
    Weekly,
    Once,
    Custom,
    Unknown(AutomationSchedule),
}

impl Repeat {
    pub(crate) const CHOICES: [Self; 6] = [
        Self::Interval,
        Self::Daily,
        Self::Weekdays,
        Self::Weekly,
        Self::Once,
        Self::Custom,
    ];

    /// The schedule kind the choice is labelled by.
    pub(crate) fn kind(&self) -> &str {
        match self {
            Self::Interval => "interval",
            Self::Daily => "daily",
            Self::Weekdays => "weekdays",
            Self::Weekly => "weekly",
            Self::Once => "once",
            Self::Custom => "custom",
            Self::Unknown(schedule) => schedule.kind(),
        }
    }

    fn needs_time(&self) -> bool {
        matches!(
            self,
            Self::Daily | Self::Weekdays | Self::Weekly | Self::Once
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AutomationDraft {
    pub(crate) prompt: String,
    pub(crate) repeat: Repeat,
    /// Minutes, as typed.
    pub(crate) interval_minutes: String,
    /// "HH:MM": daily, weekdays, weekly and once.
    pub(crate) time: String,
    /// 0 (Sunday) to 6 (Saturday).
    pub(crate) weekday: u8,
    /// "YYYY-MM-DD" in `timezone`, for a one-off run.
    pub(crate) once_date: String,
    pub(crate) rrule: String,
    pub(crate) timezone: String,
    pub(crate) project_id: Option<ProjectId>,
    pub(crate) use_worktree: bool,
    /// The form's wording of `reuse_session = false`.
    pub(crate) new_session_each_run: bool,
    /// The session the automation continues (composer "+" → 自動実行にする…).
    pub(crate) session_id: Option<TaskId>,
    pub(crate) notify: AutomationNotify,
    pub(crate) precheck_command: String,
    pub(crate) executor_profile: Option<ExecutorProfileId>,
    /// What starts it, and the limits an external trigger's runs get.
    pub(crate) trigger: TriggerDraft,
}

/// The GitHub events the dialog offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GithubEventChoice {
    PrCheckFailed,
    LabelAdded,
}

impl GithubEventChoice {
    pub(crate) const CHOICES: [Self; 2] = [Self::PrCheckFailed, Self::LabelAdded];
}

/// The trigger part of the form. Each kind keeps its own fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TriggerDraft {
    /// `None` keeps a trigger from a newer server (`unknown`) as it is.
    pub(crate) kind: Option<TriggerKind>,
    pub(crate) unknown: Option<AutomationTrigger>,
    pub(crate) plugin: Option<server_contract::PluginTrigger>,
    pub(crate) slack_workspace: String,
    pub(crate) slack_channel: String,
    /// Who the message must mention; empty listens to every post.
    pub(crate) slack_mention: String,
    pub(crate) slack_continue_thread: bool,
    pub(crate) linear_team: String,
    pub(crate) linear_assignee: String,
    /// Empty: any label.
    pub(crate) linear_label: String,
    pub(crate) github_repository: String,
    pub(crate) github_event: GithubEventChoice,
    pub(crate) github_label: String,
    /// The signing key the webhook checks deliveries with: one of the
    /// automation's own (`hook-…`) unless it was made before those.
    pub(crate) webhook_key_id: String,
    /// The secret to save under `webhook_key_id` with the automation, as
    /// generated or pasted; `None` keeps the secret the key already has.
    pub(crate) webhook_secret: Option<String>,
    /// JSON Pointer into the signed document; empty takes all of it.
    pub(crate) webhook_pointer: String,
    /// Sender IDs whose requests run without the owner's approval, as typed
    /// (separated by commas or spaces).
    pub(crate) allowed_senders: String,
    /// Minutes and turns per run, as typed.
    pub(crate) max_minutes: String,
    pub(crate) max_turns: String,
    /// Not edited here; kept as the server has it.
    pub(crate) hourly_limit: u32,
}

impl Default for TriggerDraft {
    fn default() -> Self {
        let safety = AutomationSafetyPolicy::default();
        Self {
            kind: Some(TriggerKind::Schedule),
            unknown: None,
            plugin: None,
            slack_workspace: String::new(),
            slack_channel: String::new(),
            slack_mention: "@chro".to_owned(),
            slack_continue_thread: true,
            linear_team: String::new(),
            linear_assignee: String::new(),
            linear_label: String::new(),
            github_repository: String::new(),
            github_event: GithubEventChoice::PrCheckFailed,
            github_label: String::new(),
            webhook_key_id: dedicated_webhook_key_id(),
            webhook_secret: Some(generated_webhook_secret()),
            webhook_pointer: String::new(),
            allowed_senders: String::new(),
            max_minutes: safety.max_minutes.to_string(),
            max_turns: safety.max_turns.to_string(),
            hourly_limit: safety.hourly_limit,
        }
    }
}

impl TriggerDraft {
    /// The form for an automation's settings.
    pub(crate) fn from_settings(settings: &AutomationSettings) -> Self {
        let mut draft = Self {
            kind: TriggerKind::of(&settings.trigger),
            max_minutes: settings.safety.max_minutes.to_string(),
            max_turns: settings.safety.max_turns.to_string(),
            hourly_limit: settings.safety.hourly_limit,
            allowed_senders: settings.safety.allowed_senders.join(", "),
            ..Self::default()
        };
        match &settings.trigger {
            AutomationTrigger::SlackMention {
                workspace,
                channel,
                mention,
                continue_thread,
            } => {
                draft.slack_workspace = workspace.clone();
                draft.slack_channel = channel.clone();
                draft.slack_mention = mention.clone().unwrap_or_default();
                draft.slack_continue_thread = *continue_thread;
            }
            AutomationTrigger::LinearAssigned {
                team,
                assignee,
                label,
            } => {
                draft.linear_team = team.clone();
                draft.linear_assignee = assignee.clone();
                draft.linear_label = label.clone().unwrap_or_default();
            }
            AutomationTrigger::GithubEvent { repository, event } => {
                draft.github_repository = repository.clone();
                match event {
                    GithubAutomationEvent::PrCheckFailed => {
                        draft.github_event = GithubEventChoice::PrCheckFailed;
                    }
                    GithubAutomationEvent::LabelAdded { label } => {
                        draft.github_event = GithubEventChoice::LabelAdded;
                        draft.github_label = label.clone();
                    }
                }
            }
            AutomationTrigger::Webhook {
                key_id,
                payload_pointer,
            } => {
                draft.webhook_key_id = key_id.clone();
                draft.webhook_secret = None;
                draft.webhook_pointer = payload_pointer.clone();
            }
            AutomationTrigger::Schedule | AutomationTrigger::Manual => {}
            other @ (AutomationTrigger::Other(_) | AutomationTrigger::Unknown(_)) => {
                if let Some(plugin) = other.as_plugin() {
                    draft.plugin = Some(plugin);
                } else {
                    draft.unknown = Some(other.clone());
                }
            }
        }
        draft
    }

    /// Whether the form describes an event rather than a schedule.
    pub(crate) fn is_external(&self) -> bool {
        match self.kind {
            Some(kind) => kind.is_external(),
            None => self.unknown.as_ref().is_some_and(|t| !t.is_schedule()),
        }
    }

    pub(crate) fn allowed_sender_ids(&self) -> Vec<String> {
        self.allowed_senders
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The trigger the form describes, or `None` while a required field of
    /// the chosen kind is empty.
    pub(crate) fn trigger(&self) -> Option<AutomationTrigger> {
        let text = |value: &str| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        };
        Some(match self.kind {
            None => self.unknown.clone()?,
            Some(TriggerKind::Schedule) => AutomationTrigger::Schedule,
            Some(TriggerKind::Slack) => AutomationTrigger::SlackMention {
                workspace: text(&self.slack_workspace)?,
                channel: text(&self.slack_channel)?,
                mention: text(&self.slack_mention),
                continue_thread: self.slack_continue_thread,
            },
            Some(TriggerKind::Linear) => AutomationTrigger::LinearAssigned {
                team: text(&self.linear_team)?,
                assignee: text(&self.linear_assignee)?,
                label: text(&self.linear_label),
            },
            Some(TriggerKind::Github) => AutomationTrigger::GithubEvent {
                repository: text(&self.github_repository)?,
                event: match self.github_event {
                    GithubEventChoice::PrCheckFailed => GithubAutomationEvent::PrCheckFailed,
                    GithubEventChoice::LabelAdded => GithubAutomationEvent::LabelAdded {
                        label: text(&self.github_label)?,
                    },
                },
            },
            Some(TriggerKind::Plugin) => {
                let selected = self.plugin.as_ref()?;
                AutomationTrigger::plugin(text(&selected.plugin)?, selected.event.clone())
            }
            Some(TriggerKind::Webhook) => {
                let pointer = self.webhook_pointer.trim();
                if !(pointer.is_empty() || pointer.starts_with('/')) {
                    return None;
                }
                AutomationTrigger::Webhook {
                    key_id: text(&self.webhook_key_id)?,
                    payload_pointer: pointer.to_owned(),
                }
            }
        })
    }

    /// The limits the form describes; a schedule's are the defaults, which
    /// is all the server takes for one. `None` while a limit is not a
    /// positive whole number.
    pub(crate) fn safety(&self) -> Option<AutomationSafetyPolicy> {
        if !self.is_external() {
            return Some(AutomationSafetyPolicy::default());
        }
        let positive = |value: &str| value.trim().parse::<u32>().ok().filter(|n| *n > 0);
        Some(AutomationSafetyPolicy {
            max_minutes: positive(&self.max_minutes)?,
            max_turns: positive(&self.max_turns)?,
            hourly_limit: self.hourly_limit.max(1),
            allowed_senders: self.allowed_sender_ids(),
            require_approval_for_external_writes: true,
        })
    }

    pub(crate) fn settings(&self) -> Option<AutomationSettings> {
        Some(AutomationSettings {
            trigger: self.trigger()?,
            safety: self.safety()?,
        })
    }

    /// Puts `secret` (pasted from the sender, or empty to paste next) in
    /// place of the saved one. It stays on the automation's own key; a key
    /// from before those may be shared, so the change moves to a new key
    /// of its own and the automations sharing the old one keep theirs.
    pub(crate) fn change_webhook_secret(&mut self, secret: String) {
        if !self.webhook_key_id.starts_with(DEDICATED_KEY_PREFIX) {
            self.webhook_key_id = dedicated_webhook_key_id();
        }
        self.webhook_secret = Some(secret);
    }

    /// A fresh random secret in place of the saved one (再生成).
    pub(crate) fn regenerate_webhook_secret(&mut self) {
        self.change_webhook_secret(generated_webhook_secret());
    }

    /// Whether the webhook's secret, when one is to be saved, is one the
    /// server takes.
    fn webhook_secret_valid(&self) -> bool {
        self.kind != Some(TriggerKind::Webhook)
            || self
                .webhook_secret
                .as_deref()
                .is_none_or(|secret| signing_secret(secret.trim(), &self.webhook_key_id))
    }

    /// The signing key to save before the automation: only while the
    /// webhook is the trigger and its secret is new or changed.
    pub(crate) fn webhook_key_to_save(&self) -> Option<SaveAutomationWebhookKey> {
        if self.kind != Some(TriggerKind::Webhook) || !self.webhook_secret_valid() {
            return None;
        }
        Some(SaveAutomationWebhookKey {
            key_id: self.webhook_key_id.clone(),
            secret: self.webhook_secret.as_deref()?.trim().to_owned(),
        })
    }
}

/// The prefix of a signing key an automation owns alone. The server forgets
/// such a key when the last automation naming it is deleted.
pub(crate) const DEDICATED_KEY_PREFIX: &str = "hook-";

/// A new key of the automation's own: `hook-` and 32 hex digits.
pub(crate) fn dedicated_webhook_key_id() -> String {
    format!("{DEDICATED_KEY_PREFIX}{}", uuid::Uuid::new_v4().simple())
}

/// A random signing secret: `whsec_` and 48 hex digits (about 184 random
/// bits), short enough to read whole in the dialog and nothing a sender's
/// settings field would trip on.
pub(crate) fn generated_webhook_secret() -> String {
    let second = uuid::Uuid::new_v4().simple().to_string();
    format!("whsec_{}{}", uuid::Uuid::new_v4().simple(), &second[..16])
}

/// A signing secret the server takes: 8 to 4096 characters, no spaces or
/// control characters, and not a part of the key id it is filed under.
fn signing_secret(secret: &str, key_id: &str) -> bool {
    (8..=4096).contains(&secret.len())
        && !secret.chars().any(|c| c.is_whitespace() || c.is_control())
        && !key_id.contains(secret)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftError {
    PromptRequired,
    ProjectRequired,
    IntervalTooShort,
    TimeInvalid,
    OnceInPast,
    RruleInvalid,
    /// A condition the chosen trigger needs is empty or malformed.
    TriggerIncomplete,
    /// A per-run limit is not a positive whole number.
    LimitInvalid,
    /// The webhook's new signing secret is too short or holds spaces.
    SecretInvalid,
}

pub(crate) const MIN_INTERVAL_MINUTES: u32 = 5;
pub(crate) const DEFAULT_TIME: &str = "09:00";
const DEFAULT_INTERVAL_MINUTES: u32 = 60;

/// A valid "HH:MM", 24-hour.
pub(crate) fn parse_time_of_day(time: &str) -> Option<(u32, u32)> {
    let (hours, minutes) = time.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    (hours < 24 && minutes < 60).then_some((hours, minutes))
}

fn parse_date(date: &str) -> Option<NaiveDate> {
    let bytes = date.as_bytes();
    let shaped = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit());
    shaped
        .then(|| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok())
        .flatten()
}

/// The calendar date of an instant in a zone, as "YYYY-MM-DD".
pub(crate) fn zoned_date(instant: DateTime<Utc>, timezone: &str) -> String {
    let parts = zoned_parts(
        instant,
        parse_timezone(timezone).unwrap_or(chrono_tz::Tz::UTC),
    );
    format!("{}-{:02}-{:02}", parts.year, parts.month, parts.day)
}

/// What a new draft starts from.
pub(crate) struct DraftSeed {
    pub(crate) prompt: String,
    pub(crate) project_id: Option<ProjectId>,
    pub(crate) session_id: Option<TaskId>,
    pub(crate) timezone: String,
    pub(crate) use_worktree: bool,
    pub(crate) executor_profile: Option<ExecutorProfileId>,
}

impl DraftSeed {
    pub(crate) fn new(project_id: Option<ProjectId>, timezone: String) -> Self {
        Self {
            prompt: String::new(),
            project_id,
            session_id: None,
            timezone,
            use_worktree: true,
            executor_profile: None,
        }
    }
}

/// Where a new automation runs: the seeded project (a session's own), else
/// chats, which needs no folder. Running in a repository is an explicit choice.
pub(crate) fn new_automation_project(
    seeded: Option<ProjectId>,
    projects: &[Project],
) -> Option<ProjectId> {
    seeded.or_else(|| crate::open_projects::current_general(projects))
}

/// A fresh draft. `now` seeds the weekday and the one-off date (tomorrow).
pub(crate) fn new_automation_draft(seed: DraftSeed, now: DateTime<Utc>) -> AutomationDraft {
    let tz = parse_timezone(&seed.timezone).unwrap_or(chrono_tz::Tz::UTC);
    AutomationDraft {
        prompt: seed.prompt,
        repeat: Repeat::Weekdays,
        interval_minutes: DEFAULT_INTERVAL_MINUTES.to_string(),
        time: DEFAULT_TIME.to_owned(),
        weekday: zoned_parts(now, tz).weekday,
        once_date: zoned_date(now + chrono::Duration::days(1), &seed.timezone),
        rrule: String::new(),
        timezone: seed.timezone,
        project_id: seed.project_id,
        use_worktree: seed.use_worktree,
        new_session_each_run: false,
        session_id: seed.session_id,
        notify: AutomationNotify::Reported,
        precheck_command: String::new(),
        executor_profile: seed.executor_profile,
        trigger: TriggerDraft::default(),
    }
}

/// The draft an existing automation edits.
pub(crate) fn draft_from_automation(
    automation: &Automation,
    settings: &AutomationSettings,
    now: DateTime<Utc>,
) -> AutomationDraft {
    let mut draft = new_automation_draft(
        DraftSeed {
            prompt: automation.prompt.clone(),
            project_id: Some(automation.project_id),
            session_id: automation.session_id,
            timezone: automation.timezone.clone(),
            use_worktree: automation.use_worktree,
            executor_profile: automation.executor_profile.clone(),
        },
        now,
    );
    draft.new_session_each_run = !automation.reuse_session;
    draft.notify = automation.notify.clone();
    draft.precheck_command = automation.precheck_command.clone().unwrap_or_default();
    draft.repeat = match &automation.schedule {
        AutomationSchedule::Interval { minutes } => {
            draft.interval_minutes = minutes.to_string();
            Repeat::Interval
        }
        AutomationSchedule::Daily { time } => {
            draft.time = time.clone();
            Repeat::Daily
        }
        AutomationSchedule::Weekdays { time } => {
            draft.time = time.clone();
            Repeat::Weekdays
        }
        AutomationSchedule::Weekly { weekday, time } => {
            draft.time = time.clone();
            draft.weekday = *weekday;
            Repeat::Weekly
        }
        AutomationSchedule::Once { at } => {
            let tz = parse_timezone(&automation.timezone).unwrap_or(chrono_tz::Tz::UTC);
            let parts = zoned_parts(*at, tz);
            draft.once_date = zoned_date(*at, &automation.timezone);
            draft.time = format!("{:02}:{:02}", parts.hour, parts.minute);
            Repeat::Once
        }
        AutomationSchedule::Custom { rrule } => {
            draft.rrule = rrule.clone();
            Repeat::Custom
        }
        other @ AutomationSchedule::Other(_) => Repeat::Unknown(other.clone()),
    };
    draft.trigger = TriggerDraft::from_settings(settings);
    draft
}

const RRULE_FREQS: [&str; 7] = [
    "SECONDLY", "MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY",
];

/// "RRULE:FREQ=DAILY;BYHOUR=9" → "FREQ=DAILY;BYHOUR=9", or `None` if malformed.
pub(crate) fn normalize_rrule(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let body = match trimmed.get(..6) {
        Some(prefix) if prefix.eq_ignore_ascii_case("RRULE:") => &trimmed[6..],
        _ => trimmed,
    };
    if body.is_empty() {
        return None;
    }
    let mut freq = false;
    for field in body.split(';') {
        let (key, value) = field.split_once('=')?;
        let well_formed = !key.is_empty()
            && key.bytes().all(|byte| byte.is_ascii_alphabetic())
            && !value.is_empty()
            && !value.contains('=');
        if !well_formed {
            return None;
        }
        if key.eq_ignore_ascii_case("FREQ") {
            if !RRULE_FREQS.contains(&value.to_ascii_uppercase().as_str()) {
                return None;
            }
            freq = true;
        }
    }
    freq.then(|| body.to_uppercase())
}

/// The schedule the draft describes, or why it does not describe one.
pub(crate) fn draft_schedule(
    draft: &AutomationDraft,
    now: DateTime<Utc>,
) -> Result<AutomationSchedule, DraftError> {
    let time = if draft.repeat.needs_time() {
        Some(parse_time_of_day(&draft.time).ok_or(DraftError::TimeInvalid)?)
    } else {
        None
    };
    match &draft.repeat {
        Repeat::Interval => match draft.interval_minutes.trim().parse::<u32>() {
            Ok(minutes) if minutes >= MIN_INTERVAL_MINUTES => {
                Ok(AutomationSchedule::Interval { minutes })
            }
            _ => Err(DraftError::IntervalTooShort),
        },
        Repeat::Daily => Ok(AutomationSchedule::Daily {
            time: draft.time.clone(),
        }),
        Repeat::Weekdays => Ok(AutomationSchedule::Weekdays {
            time: draft.time.clone(),
        }),
        Repeat::Weekly => Ok(AutomationSchedule::Weekly {
            weekday: draft.weekday,
            time: draft.time.clone(),
        }),
        Repeat::Once => {
            let date = parse_date(&draft.once_date).ok_or(DraftError::TimeInvalid)?;
            let (hour, minute) = time.unwrap_or_default();
            let tz = parse_timezone(&draft.timezone).unwrap_or(chrono_tz::Tz::UTC);
            let at =
                zoned_wall_time_to_utc(date, hour, minute, tz).ok_or(DraftError::TimeInvalid)?;
            if at <= now {
                return Err(DraftError::OnceInPast);
            }
            Ok(AutomationSchedule::Once { at })
        }
        Repeat::Custom => normalize_rrule(&draft.rrule)
            .map(|rrule| AutomationSchedule::Custom { rrule })
            .ok_or(DraftError::RruleInvalid),
        Repeat::Unknown(schedule) => Ok(schedule.clone()),
    }
}

/// Everything wrong with the draft, in the order the form shows its fields.
/// An external trigger has no schedule to check: its conditions and limits
/// take the schedule's place.
pub(crate) fn validate_draft(draft: &AutomationDraft, now: DateTime<Utc>) -> Vec<DraftError> {
    let mut errors = Vec::new();
    if draft.prompt.trim().is_empty() {
        errors.push(DraftError::PromptRequired);
    }
    if draft.trigger.is_external() {
        if draft.trigger.trigger().is_none() {
            errors.push(DraftError::TriggerIncomplete);
        }
        if draft.trigger.safety().is_none() {
            errors.push(DraftError::LimitInvalid);
        }
        if !draft.trigger.webhook_secret_valid() {
            errors.push(DraftError::SecretInvalid);
        }
    } else if let Err(error) = draft_schedule(draft, now) {
        errors.push(error);
    }
    if draft.project_id.is_none() {
        errors.push(DraftError::ProjectRequired);
    }
    errors
}

fn precheck(draft: &AutomationDraft) -> Option<String> {
    let command = draft.precheck_command.trim();
    (!command.is_empty()).then(|| command.to_owned())
}

/// The create request, or `None` while the draft is invalid. An event's
/// automation sends no schedule; the server keeps an inert one for older
/// clients.
pub(crate) fn create_request_from_draft(
    draft: &AutomationDraft,
    now: DateTime<Utc>,
) -> Option<ConfiguredAutomation<CreateAutomationRequest>> {
    if !validate_draft(draft, now).is_empty() {
        return None;
    }
    let settings = draft.trigger.settings()?;
    let external = draft.trigger.is_external();
    let schedule = if external {
        AutomationSchedule::Other(serde_json::Value::Null)
    } else {
        draft_schedule(draft, now).ok()?
    };
    Some(ConfiguredAutomation {
        automation: CreateAutomationRequest {
            missed_run_grace_minutes: None,
            project_id: draft.project_id?,
            prompt: draft.prompt.trim().to_owned(),
            schedule,
            timezone: draft.timezone.clone(),
            name: None,
            executor_profile: draft.executor_profile.clone(),
            use_worktree: Some(draft.use_worktree),
            // Each request an event brings is its own session.
            reuse_session: Some(!external && !draft.new_session_each_run),
            session_id: draft.session_id.filter(|_| !external),
            precheck_command: precheck(draft).filter(|_| !external),
            precheck_timeout_secs: None,
            notify: Some(draft.notify.clone()),
            enabled: None,
        },
        settings,
    })
}

/// Whether a patch would change nothing.
pub(crate) fn patch_is_empty(patch: &AutomationPatch) -> bool {
    patch.changes.is_empty() && patch.trigger.is_none() && patch.safety.is_none()
}

/// Profiles compare with unset and explicit-null overrides alike.
fn same_profile(a: Option<&ExecutorProfileId>, b: Option<&ExecutorProfileId>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            a.executor == b.executor
                && a.variant == b.variant
                && a.model == b.model
                && a.reasoning_effort == b.reasoning_effort
                && a.speed == b.speed
        }
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// The fields of the draft that differ from the automation it edits. `None`
/// while the draft is invalid; an empty patch when nothing changed. A
/// schedule an event's automation still carries is left as it is.
pub(crate) fn update_request_from_draft(
    draft: &AutomationDraft,
    original: &Automation,
    original_settings: &AutomationSettings,
    now: DateTime<Utc>,
) -> Option<AutomationPatch> {
    let ConfiguredAutomation {
        automation: create,
        settings,
    } = create_request_from_draft(draft, now)?;
    let external = draft.trigger.is_external();
    let mut patch = UpdateAutomationRequest::default();
    if create.project_id != original.project_id {
        patch.project_id = Some(create.project_id);
    }
    if create.prompt != original.prompt {
        patch.prompt = Some(create.prompt);
    }
    if !external && create.schedule != original.schedule {
        patch.schedule = Some(create.schedule);
    }
    if !external && create.timezone != original.timezone {
        patch.timezone = Some(create.timezone);
    }
    if !same_profile(
        create.executor_profile.as_ref(),
        original.executor_profile.as_ref(),
    ) {
        patch.executor_profile = Some(create.executor_profile);
    }
    if create.use_worktree != Some(original.use_worktree) {
        patch.use_worktree = create.use_worktree;
    }
    if create.reuse_session != Some(original.reuse_session) {
        patch.reuse_session = create.reuse_session;
    }
    if create.precheck_command != original.precheck_command {
        patch.precheck_command = Some(create.precheck_command);
    }
    if create.notify.as_ref() != Some(&original.notify) {
        patch.notify = create.notify;
    }
    let trigger_changed = settings.trigger != original_settings.trigger;
    let safety_changed = settings.safety != original_settings.safety;
    Some(AutomationPatch {
        changes: patch,
        trigger: trigger_changed.then(|| settings.trigger.clone()),
        // A trigger change resends the limits: they belong to the trigger
        // (a schedule takes only the defaults).
        safety: (trigger_changed || safety_changed).then_some(settings.safety),
    })
}

// -- Slack connection form ---------------------------------------------------

/// Why the Slack connection form cannot be sent yet: what the server would
/// refuse, said before the tokens leave the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CredentialFormError {
    AppTokenInvalid,
    BotTokenInvalid,
}

impl CredentialFormError {
    pub(crate) fn text(self, locale: Locale) -> &'static str {
        let ja = locale == Locale::Ja;
        match self {
            Self::AppTokenInvalid if ja => {
                "App-Level Token には xapp- で始まる値を入力してください。"
            }
            Self::AppTokenInvalid => "Enter an App-Level Token starting with xapp-.",
            Self::BotTokenInvalid if ja => {
                "Bot User OAuth Token には xoxb- で始まる値を入力してください。"
            }
            Self::BotTokenInvalid => "Enter a Bot User OAuth Token starting with xoxb-.",
        }
    }
}

/// The connect-a-workspace dialog as typed. The workspace is not asked
/// for: the server reads it, and its name, from the bot token.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct SlackConnectionForm {
    pub(crate) app_token: String,
    pub(crate) bot_token: String,
}

impl SlackConnectionForm {
    /// The request to save, or every problem to show.
    pub(crate) fn request(
        &self,
    ) -> Result<SaveAutomationSlackConnection, Vec<CredentialFormError>> {
        let app_token = self.app_token.trim();
        let bot_token = self.bot_token.trim();
        let mut errors = Vec::new();
        if !slack_token(app_token, "xapp-") {
            errors.push(CredentialFormError::AppTokenInvalid);
        }
        if !slack_token(bot_token, "xoxb-") {
            errors.push(CredentialFormError::BotTokenInvalid);
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(SaveAutomationSlackConnection {
            workspace: String::new(),
            workspace_name: None,
            app_token: app_token.to_owned(),
            bot_token: Some(bot_token.to_owned()),
        })
    }
}

fn slack_token(value: &str, prefix: &str) -> bool {
    value.len() <= 4096
        && value.strip_prefix(prefix).is_some_and(|rest| {
            rest.bytes().any(|b| b.is_ascii_alphanumeric())
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
}

/// The bot scopes the Slack trigger needs: hear mentions and messages in
/// public and private channels and direct messages, and reply in threads.
pub(crate) const SLACK_BOT_SCOPES: [&str; 5] = [
    "app_mentions:read",
    "channels:history",
    "groups:history",
    "im:history",
    "chat:write",
];

/// The bot events the Slack trigger listens to over Socket Mode.
pub(crate) const SLACK_BOT_EVENTS: [&str; 4] = [
    "app_mention",
    "message.channels",
    "message.groups",
    "message.im",
];

/// The app manifest of a Slack app the Slack trigger works with: Socket
/// Mode on (no public URL), the bot's scopes and events.
pub(crate) fn slack_app_manifest() -> serde_json::Value {
    serde_json::json!({
        "display_information": {
            "name": "Chro",
            "description": "Runs Chro automations from Slack mentions and messages.",
        },
        "features": {
            "bot_user": {"display_name": "Chro", "always_online": true},
        },
        "oauth_config": {
            "scopes": {"bot": SLACK_BOT_SCOPES},
        },
        "settings": {
            "event_subscriptions": {"bot_events": SLACK_BOT_EVENTS},
            "interactivity": {"is_enabled": false},
            "org_deploy_enabled": false,
            "socket_mode_enabled": true,
            "token_rotation_enabled": false,
        },
    })
}

/// Slack's create-an-app page, filled in with [`slack_app_manifest`].
pub(crate) fn slack_app_create_url() -> String {
    let manifest = slack_app_manifest().to_string();
    format!(
        "https://api.slack.com/apps?new_app=1&manifest_json={}",
        percent_encoding::utf8_percent_encode(&manifest, percent_encoding::NON_ALPHANUMERIC)
    )
}

#[cfg(test)]
mod tests {
    use backend_protocol::BaseCodingAgent;

    use super::super::list::tests::automation;
    use super::*;
    use crate::automations::format::tests::at;

    fn now() -> DateTime<Utc> {
        at("2026-11-29T01:00:00Z")
    }

    fn project() -> ProjectId {
        "00000000-0000-0000-0000-0000000000b1".parse().unwrap()
    }

    fn draft() -> AutomationDraft {
        let mut seed = DraftSeed::new(Some(project()), "Asia/Tokyo".into());
        seed.prompt = "Check dependencies.".into();
        new_automation_draft(seed, now())
    }

    fn with(change: impl FnOnce(&mut AutomationDraft)) -> AutomationDraft {
        let mut draft = draft();
        change(&mut draft);
        draft
    }

    #[test]
    fn a_wall_time_converts_to_the_instant_in_its_zone() {
        let convert = |date: &str, zone: &str| {
            let tz = parse_timezone(zone).unwrap();
            zoned_wall_time_to_utc(parse_date(date).unwrap(), 9, 0, tz).unwrap()
        };
        assert_eq!(
            convert("2026-12-01", "Asia/Tokyo"),
            at("2026-12-01T00:00:00Z")
        );
        assert_eq!(
            convert("2026-07-01", "America/New_York"),
            at("2026-07-01T13:00:00Z")
        );
        assert_eq!(
            convert("2026-12-01", "America/New_York"),
            at("2026-12-01T14:00:00Z")
        );
    }

    #[test]
    fn a_new_draft_runs_on_weekdays_at_nine_and_reports_to_the_inbox() {
        let fresh = draft();
        assert_eq!(fresh.repeat, Repeat::Weekdays);
        assert_eq!(fresh.time, "09:00");
        assert_eq!(fresh.weekday, 0);
        assert_eq!(fresh.once_date, "2026-11-30");
        assert_eq!(fresh.notify, AutomationNotify::Reported);
        assert!(fresh.use_worktree);
        assert!(!fresh.new_session_each_run);
        assert_eq!(fresh.session_id, None);
    }

    /// A repository, a chats root of an older build, or the current chats root.
    #[derive(Clone, Copy)]
    enum Kind {
        Repo,
        LegacyChats,
        Chats,
    }

    fn backend_project(number: u128, kind: Kind) -> backend_protocol::Project {
        let now = chrono::Utc::now();
        backend_protocol::Project {
            id: ProjectId::from_uuid(uuid::Uuid::from_u128(number)),
            slug: None,
            name: format!("project-{number}"),
            git_repo_path: format!("/work/{number}"),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: now,
            updated_at: now,
            is_general: !matches!(kind, Kind::Repo),
            is_current_general: matches!(kind, Kind::Chats),
        }
    }

    #[test]
    fn a_new_automation_runs_in_chats_unless_a_project_is_seeded() {
        let repo = backend_project(1, Kind::Repo);
        let legacy = backend_project(2, Kind::LegacyChats);
        let chats = backend_project(3, Kind::Chats);
        let projects = [repo.clone(), legacy.clone(), chats.clone()];

        assert_eq!(new_automation_project(None, &projects), Some(chats.id));
        assert_eq!(
            new_automation_project(Some(repo.id), &projects),
            Some(repo.id)
        );
        assert_eq!(new_automation_project(None, &[repo, legacy]), None);
    }

    #[test]
    fn each_kind_builds_from_its_own_fields() {
        let schedule = |draft: AutomationDraft| draft_schedule(&draft, now());
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Daily;
                d.time = "02:00".into();
            })),
            Ok(AutomationSchedule::Daily {
                time: "02:00".into()
            })
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Weekly;
                d.weekday = 1;
                d.time = "10:00".into();
            })),
            Ok(AutomationSchedule::Weekly {
                weekday: 1,
                time: "10:00".into()
            })
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Interval;
                d.interval_minutes = "30".into();
            })),
            Ok(AutomationSchedule::Interval { minutes: 30 })
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Once;
                d.once_date = "2026-12-01".into();
            })),
            Ok(AutomationSchedule::Once {
                at: at("2026-12-01T00:00:00Z")
            })
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Custom;
                d.rrule = "rrule:freq=weekly;byday=mo".into();
            })),
            Ok(AutomationSchedule::Custom {
                rrule: "FREQ=WEEKLY;BYDAY=MO".into()
            })
        );
    }

    #[test]
    fn what_the_server_would_refuse_is_rejected() {
        let schedule = |draft: AutomationDraft| draft_schedule(&draft, now());
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Interval;
                d.interval_minutes = "4".into();
            })),
            Err(DraftError::IntervalTooShort)
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Interval;
                d.interval_minutes = "soon".into();
            })),
            Err(DraftError::IntervalTooShort)
        );
        assert_eq!(
            schedule(with(|d| d.time = "25:00".into())),
            Err(DraftError::TimeInvalid)
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Once;
                d.once_date = "2026-11-29".into();
            })),
            Err(DraftError::OnceInPast)
        );
        assert_eq!(
            schedule(with(|d| {
                d.repeat = Repeat::Custom;
                d.rrule = "BYDAY=MO".into();
            })),
            Err(DraftError::RruleInvalid)
        );
    }

    #[test]
    fn an_rrule_loses_its_prefix_and_needs_a_known_freq() {
        assert_eq!(
            normalize_rrule(" RRULE:FREQ=DAILY;BYHOUR=9 ").as_deref(),
            Some("FREQ=DAILY;BYHOUR=9")
        );
        assert_eq!(normalize_rrule("FREQ=FORTNIGHTLY"), None);
        assert_eq!(normalize_rrule("FREQ=DAILY;;"), None);
        assert_eq!(normalize_rrule(""), None);
    }

    #[test]
    fn validation_lists_every_problem_in_form_order() {
        let broken = with(|d| {
            d.prompt = "  ".into();
            d.project_id = None;
            d.time = "x".into();
        });
        assert_eq!(
            validate_draft(&broken, now()),
            vec![
                DraftError::PromptRequired,
                DraftError::TimeInvalid,
                DraftError::ProjectRequired
            ]
        );
        assert!(validate_draft(&draft(), now()).is_empty());
    }

    #[test]
    fn a_create_request_inverts_new_session_each_run_and_names_the_session() {
        let session: TaskId = "00000000-0000-0000-0000-0000000000f9".parse().unwrap();
        let profile = ExecutorProfileId {
            executor: BaseCodingAgent::Codex,
            variant: None,
            model: Some("gpt-6.1-sol".into()),
            reasoning_effort: None,
            speed: None,
        };
        let request = create_request_from_draft(
            &with(|d| {
                d.session_id = Some(session);
                d.new_session_each_run = true;
                d.precheck_command = "  ".into();
                d.executor_profile = Some(profile.clone());
            }),
            now(),
        )
        .unwrap()
        .automation;
        assert_eq!(request.project_id, project());
        assert_eq!(request.prompt, "Check dependencies.");
        assert_eq!(
            request.schedule,
            AutomationSchedule::Weekdays {
                time: "09:00".into()
            }
        );
        assert_eq!(request.timezone, "Asia/Tokyo");
        assert_eq!(request.executor_profile, Some(profile));
        assert_eq!(request.use_worktree, Some(true));
        assert_eq!(request.reuse_session, Some(false));
        assert_eq!(request.precheck_command, None);
        assert_eq!(request.notify, Some(AutomationNotify::Reported));
        assert_eq!(request.session_id, Some(session));
        assert!(create_request_from_draft(&with(|d| d.prompt.clear()), now()).is_none());
    }

    #[test]
    fn editing_without_changes_sends_nothing() {
        for schedule in [
            AutomationSchedule::Weekdays {
                time: "09:00".into(),
            },
            AutomationSchedule::Weekly {
                weekday: 3,
                time: "18:30".into(),
            },
            AutomationSchedule::Interval { minutes: 45 },
            AutomationSchedule::Once {
                at: at("2026-12-24T09:00:00Z"),
            },
            AutomationSchedule::Custom {
                rrule: "FREQ=MONTHLY;BYMONTHDAY=1".into(),
            },
            AutomationSchedule::Other(serde_json::json!({"kind": "on_push"})),
        ] {
            let mut original = automation();
            original.schedule = schedule;
            original.prompt = "Check dependencies.".into();
            original.executor_profile = Some(ExecutorProfileId {
                executor: BaseCodingAgent::Codex,
                variant: None,
                model: None,
                reasoning_effort: None,
                speed: None,
            });
            let settings = AutomationSettings::default();
            let edit = draft_from_automation(&original, &settings, now());
            let patch = update_request_from_draft(&edit, &original, &settings, now()).unwrap();
            assert!(patch_is_empty(&patch), "{patch:?}");
        }
    }

    #[test]
    fn an_edit_patches_only_what_changed() {
        let mut original = automation();
        original.prompt = "Check dependencies.".into();
        let settings = AutomationSettings::default();
        let mut edit = draft_from_automation(&original, &settings, now());
        edit.time = "10:00".into();
        edit.notify = AutomationNotify::Always;
        edit.precheck_command = "test -f go".into();
        let patch = update_request_from_draft(&edit, &original, &settings, now()).unwrap();
        assert_eq!((patch.trigger, patch.safety), (None, None));
        assert_eq!(
            patch.changes,
            UpdateAutomationRequest {
                schedule: Some(AutomationSchedule::Weekdays {
                    time: "10:00".into()
                }),
                notify: Some(AutomationNotify::Always),
                precheck_command: Some(Some("test -f go".into())),
                ..Default::default()
            }
        );
    }

    fn slack(draft: &mut AutomationDraft) {
        draft.trigger.kind = Some(TriggerKind::Slack);
        draft.trigger.slack_workspace = "T01".into();
        draft.trigger.slack_channel = "eng-requests".into();
        draft.trigger.allowed_senders = "U1, U2 U3".into();
    }

    #[test]
    fn an_event_automation_sends_its_trigger_and_limits_but_no_schedule() {
        let request = create_request_from_draft(
            &with(|d| {
                slack(d);
                d.time = "not a time".into();
                d.precheck_command = "git fetch".into();
                d.trigger.max_minutes = "20".into();
            }),
            now(),
        )
        .expect("a schedule field does not hold an event back");
        assert_eq!(
            request.settings.trigger,
            AutomationTrigger::SlackMention {
                workspace: "T01".into(),
                channel: "eng-requests".into(),
                mention: Some("@chro".into()),
                continue_thread: true,
            }
        );
        let safety = &request.settings.safety;
        assert_eq!((safety.max_minutes, safety.max_turns), (20, 40));
        assert_eq!(safety.allowed_senders, ["U1", "U2", "U3"]);
        assert!(safety.require_approval_for_external_writes);
        let automation = &request.automation;
        assert_eq!(
            automation.schedule,
            AutomationSchedule::Other(serde_json::Value::Null)
        );
        assert_eq!(automation.reuse_session, Some(false));
        assert_eq!(automation.precheck_command, None);
    }

    #[test]
    fn an_event_needs_its_conditions_and_positive_limits() {
        let missing = with(|d| {
            slack(d);
            d.trigger.slack_channel = " ".into();
            d.trigger.max_turns = "0".into();
        });
        assert_eq!(
            validate_draft(&missing, now()),
            vec![DraftError::TriggerIncomplete, DraftError::LimitInvalid]
        );
        let label = with(|d| {
            d.trigger.kind = Some(TriggerKind::Github);
            d.trigger.github_repository = "acme/demo".into();
            d.trigger.github_event = GithubEventChoice::LabelAdded;
        });
        assert_eq!(
            validate_draft(&label, now()),
            vec![DraftError::TriggerIncomplete]
        );
        let pointer = with(|d| {
            d.trigger.kind = Some(TriggerKind::Webhook);
            d.trigger.webhook_key_id = "sentry".into();
            d.trigger.webhook_pointer = "event".into();
        });
        assert_eq!(
            validate_draft(&pointer, now()),
            vec![DraftError::TriggerIncomplete]
        );
    }

    #[test]
    fn switching_kinds_keeps_each_kinds_fields() {
        let mut draft = with(slack);
        draft.trigger.kind = Some(TriggerKind::Webhook);
        draft.trigger.kind = Some(TriggerKind::Slack);
        assert_eq!(draft.trigger.slack_channel, "eng-requests");
        draft.trigger.kind = Some(TriggerKind::Schedule);
        assert!(!draft.trigger.is_external());
        assert_eq!(
            draft.trigger.safety(),
            Some(AutomationSafetyPolicy::default()),
            "a schedule takes only the default limits"
        );
    }

    #[test]
    fn an_edit_to_an_event_patches_its_trigger_and_limits_only_when_they_change() {
        let mut original = automation();
        original.prompt = "Check dependencies.".into();
        original.reuse_session = false;
        let settings = with(slack).trigger.settings().unwrap();
        let edit = draft_from_automation(&original, &settings, now());
        assert_eq!(edit.trigger.allowed_senders, "U1, U2, U3");
        let unchanged = update_request_from_draft(&edit, &original, &settings, now()).unwrap();
        assert!(patch_is_empty(&unchanged), "{unchanged:?}");

        let mut tighter = edit.clone();
        tighter.trigger.max_turns = "12".into();
        let patch = update_request_from_draft(&tighter, &original, &settings, now()).unwrap();
        assert_eq!(patch.trigger, None);
        assert_eq!(patch.safety.map(|s| s.max_turns), Some(12));

        let mut back = edit;
        back.trigger.kind = Some(TriggerKind::Schedule);
        let patch = update_request_from_draft(&back, &original, &settings, now()).unwrap();
        assert_eq!(patch.trigger, Some(AutomationTrigger::Schedule));
        assert_eq!(patch.safety, Some(AutomationSafetyPolicy::default()));
    }

    #[test]
    fn plugin_event_round_trips_and_can_be_changed_to_all_events() {
        let request = create_request_from_draft(
            &with(|d| {
                d.trigger.kind = Some(TriggerKind::Plugin);
                d.trigger.plugin = Some(server_contract::PluginTrigger {
                    plugin: "repo.alerts".into(),
                    event: Some("open".into()),
                });
            }),
            now(),
        )
        .unwrap();
        let settings = request.settings;
        assert_eq!(
            settings.trigger,
            AutomationTrigger::plugin("repo.alerts".into(), Some("open".into()))
        );
        assert_eq!(
            crate::automations::intake::trigger_summary(&settings.trigger, Locale::Ja).as_deref(),
            Some("repo.alerts · open")
        );
        let original = automation();
        let mut edit = draft_from_automation(&original, &settings, now());
        assert_eq!(edit.trigger.trigger().as_ref(), Some(&settings.trigger));
        edit.trigger.plugin.as_mut().unwrap().event = None;
        let patch = update_request_from_draft(&edit, &original, &settings, now()).unwrap();
        assert_eq!(
            patch.trigger,
            Some(AutomationTrigger::plugin("repo.alerts".into(), None))
        );
    }

    #[test]
    fn a_trigger_from_a_newer_server_is_kept_as_it_is() {
        let future = AutomationTrigger::Unknown(serde_json::json!({"kind": "future", "x": 1}));
        let settings = AutomationSettings {
            trigger: future.clone(),
            safety: AutomationSafetyPolicy::default(),
        };
        let mut original = automation();
        original.prompt = "Check dependencies.".into();
        let edit = draft_from_automation(&original, &settings, now());
        assert_eq!(edit.trigger.kind, None);
        assert_eq!(edit.trigger.trigger(), Some(future));
        let patch = update_request_from_draft(&edit, &original, &settings, now()).unwrap();
        assert_eq!(patch.trigger, None);
    }

    #[test]
    fn a_slack_connection_needs_both_tokens_and_leaves_the_workspace_to_the_server() {
        let form = SlackConnectionForm {
            app_token: "xapp-1-A0-abc\n".into(),
            bot_token: "  xoxb-1-2 ".into(),
        };
        let request = form.request().unwrap();
        assert_eq!(
            request.workspace, "",
            "the server reads it from the bot token"
        );
        assert_eq!(request.app_token, "xapp-1-A0-abc");
        assert_eq!(request.bot_token.as_deref(), Some("xoxb-1-2"));
        assert_eq!(
            SlackConnectionForm::default().request().unwrap_err(),
            vec![
                CredentialFormError::AppTokenInvalid,
                CredentialFormError::BotTokenInvalid
            ]
        );
        let swapped = SlackConnectionForm {
            app_token: "xoxb-1".into(),
            bot_token: "xapp-1".into(),
        };
        assert_eq!(
            swapped.request().unwrap_err(),
            vec![
                CredentialFormError::AppTokenInvalid,
                CredentialFormError::BotTokenInvalid
            ]
        );
    }

    #[test]
    fn the_slack_app_manifest_turns_socket_mode_on_with_the_triggers_scopes_and_events() {
        let manifest = slack_app_manifest();
        assert_eq!(manifest["settings"]["socket_mode_enabled"], true);
        assert_eq!(
            manifest["oauth_config"]["scopes"]["bot"],
            serde_json::json!(SLACK_BOT_SCOPES)
        );
        assert_eq!(
            manifest["settings"]["event_subscriptions"]["bot_events"],
            serde_json::json!(SLACK_BOT_EVENTS)
        );
        let url = slack_app_create_url();
        assert!(
            ui_core::external_url::ExternalUrl::parse(&url).is_ok(),
            "the link opens: {} bytes",
            url.len()
        );
        let encoded = url
            .strip_prefix("https://api.slack.com/apps?new_app=1&manifest_json=")
            .expect("Slack's create-an-app page");
        assert!(!encoded.contains(['{', '"', ' ', '&']), "{encoded}");
        let decoded = percent_encoding::percent_decode_str(encoded)
            .decode_utf8()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&decoded).unwrap(),
            manifest
        );
    }

    fn webhook(draft: &mut AutomationDraft) {
        draft.trigger.kind = Some(TriggerKind::Webhook);
    }

    #[test]
    fn a_new_webhook_comes_with_a_key_and_a_secret_of_its_own() {
        let draft = with(webhook);
        let trigger = &draft.trigger;
        let key = trigger.webhook_key_id.strip_prefix("hook-").unwrap();
        assert_eq!(key.len(), 32);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        let secret = trigger.webhook_secret.as_deref().unwrap();
        let hex = secret.strip_prefix("whsec_").unwrap();
        assert_eq!(hex.len(), 48);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(
            with(webhook).trigger.webhook_secret.as_deref(),
            Some(secret),
            "each form makes its own"
        );
        let save = trigger.webhook_key_to_save().expect("the key to save");
        assert_eq!(
            (save.key_id.as_str(), save.secret.as_str()),
            (trigger.webhook_key_id.as_str(), secret)
        );
        let request = create_request_from_draft(&draft, now()).unwrap();
        assert_eq!(
            request.settings.trigger,
            AutomationTrigger::Webhook {
                key_id: trigger.webhook_key_id.clone(),
                payload_pointer: String::new(),
            }
        );
        let schedule = with(|_| {});
        assert!(
            schedule.trigger.webhook_key_to_save().is_none(),
            "no key is saved unless the webhook is the trigger"
        );
    }

    #[test]
    fn a_pasted_secret_is_trimmed_and_must_be_one_the_server_takes() {
        let mut draft = with(webhook);
        draft.trigger.webhook_secret = Some(" sentry-client-secret\n".into());
        assert_eq!(
            draft.trigger.webhook_key_to_save().unwrap().secret,
            "sentry-client-secret"
        );
        for bad in ["short", "has a space", ""] {
            draft.trigger.webhook_secret = Some(bad.into());
            assert_eq!(
                validate_draft(&draft, now()),
                vec![DraftError::SecretInvalid],
                "{bad:?}"
            );
            assert!(draft.trigger.webhook_key_to_save().is_none());
        }
        let key = draft.trigger.webhook_key_id.clone();
        draft.trigger.webhook_secret = Some(key);
        assert_eq!(
            validate_draft(&draft, now()),
            vec![DraftError::SecretInvalid],
            "a secret inside its key id"
        );
        draft.trigger.kind = Some(TriggerKind::Slack);
        assert!(
            !validate_draft(&draft, now()).contains(&DraftError::SecretInvalid),
            "another trigger does not care"
        );
    }

    #[test]
    fn editing_a_webhook_keeps_its_key_until_its_secret_changes() {
        let mut original = automation();
        original.prompt = "Check dependencies.".into();
        original.reuse_session = false;
        let settings = AutomationSettings {
            trigger: AutomationTrigger::Webhook {
                key_id: "hook-0123".into(),
                payload_pointer: "/event".into(),
            },
            safety: AutomationSafetyPolicy::default(),
        };
        let edit = draft_from_automation(&original, &settings, now());
        assert_eq!(edit.trigger.webhook_secret, None);
        assert!(edit.trigger.webhook_key_to_save().is_none());
        let unchanged = update_request_from_draft(&edit, &original, &settings, now()).unwrap();
        assert!(patch_is_empty(&unchanged), "{unchanged:?}");

        let mut regenerated = edit.clone();
        regenerated.trigger.regenerate_webhook_secret();
        assert_eq!(regenerated.trigger.webhook_key_id, "hook-0123");
        let save = regenerated.trigger.webhook_key_to_save().unwrap();
        assert_eq!(save.key_id, "hook-0123");
        assert!(save.secret.starts_with("whsec_"));
        let patch = update_request_from_draft(&regenerated, &original, &settings, now()).unwrap();
        assert!(
            patch_is_empty(&patch),
            "the secret lives in the keychain only"
        );

        // A key from before the automation's own ones may be shared.
        let shared = AutomationSettings {
            trigger: AutomationTrigger::Webhook {
                key_id: "sentry".into(),
                payload_pointer: String::new(),
            },
            ..settings
        };
        let mut changed = draft_from_automation(&original, &shared, now());
        changed.trigger.change_webhook_secret(String::new());
        assert!(changed.trigger.webhook_key_id.starts_with("hook-"));
        assert_eq!(
            validate_draft(&changed, now()),
            vec![DraftError::SecretInvalid],
            "the secret to paste is still empty"
        );
        changed.trigger.webhook_secret = Some("pasted-from-sentry".into());
        let patch = update_request_from_draft(&changed, &original, &shared, now()).unwrap();
        assert_eq!(
            patch.trigger,
            Some(AutomationTrigger::Webhook {
                key_id: changed.trigger.webhook_key_id.clone(),
                payload_pointer: String::new(),
            })
        );
    }
}
