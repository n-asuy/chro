//! Scheduled automations: the `/rpc/automations` contract between the server
//! and the desktop app. Keys are snake_case and times are RFC 3339 in UTC.
//!
//! Values a newer server may add (an outcome, a notify condition, a schedule
//! kind) are kept as they arrived rather than rejected, so an older app shows
//! them generically and writes them back unchanged.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::{AutomationId, AutomationRunId, ExecutorProfileId, ProjectId, RunId, TaskId};

/// A string-valued wire enum whose unknown values survive a round trip.
macro_rules! open_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
            /// A value this build does not know, kept verbatim.
            Other(String),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Other(value) => value,
                }
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                match value {
                    $($wire => Self::$variant,)+
                    other => Self::Other(other.to_owned()),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer).map(|value| Self::from(value.as_str()))
            }
        }
    };
}

open_enum! {
    /// Which runs reach the inbox.
    AutomationNotify {
        /// Runs that reported something, and failed runs (the default).
        Reported => "reported",
        Always => "always",
        Failed => "failed",
        Never => "never",
    }
}

impl AutomationNotify {
    /// The choices the dialog offers, in its order.
    pub const OPTIONS: [Self; 4] = [Self::Reported, Self::Always, Self::Failed, Self::Never];
}

open_enum! {
    /// What came of one occurrence.
    AutomationOutcome {
        Running => "running",
        Reported => "reported",
        NoReport => "no_report",
        Failed => "failed",
        SkippedPrecheck => "skipped_precheck",
        SkippedMissed => "skipped_missed",
        SkippedOverlap => "skipped_overlap",
    }
}

/// Schedule and manual runs retain their original string encoding. Configured
/// triggers carry their matching conditions alongside the kind.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "kind", rename_all = "snake_case")]
pub enum AutomationTrigger {
    #[default]
    Schedule,
    Manual,
    SlackMention {
        workspace: String,
        channel: String,
        #[serde(default)]
        mention: Option<String>,
        #[serde(default)]
        continue_thread: bool,
    },
    LinearAssigned {
        team: String,
        assignee: String,
        #[serde(default)]
        label: Option<String>,
    },
    GithubEvent {
        repository: String,
        event: GithubAutomationEvent,
    },
    Webhook {
        key_id: String,
        /// JSON Pointer into the signed document. Empty selects the whole document.
        #[serde(default)]
        payload_pointer: String,
    },
    #[serde(skip)]
    Other(String),
    #[serde(skip)]
    Unknown(Value),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GithubAutomationEvent {
    PrCheckFailed,
    LabelAdded { label: String },
}

impl From<&str> for AutomationTrigger {
    fn from(kind: &str) -> Self {
        match kind {
            "schedule" => Self::Schedule,
            "manual" => Self::Manual,
            _ => Self::Other(kind.to_owned()),
        }
    }
}

/// Encoded as the extension object so exhaustive clients can round-trip it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginTrigger {
    pub plugin: String,
    pub event: Option<String>,
}
impl AutomationTrigger {
    pub fn plugin(plugin: String, event: Option<String>) -> Self {
        Self::Unknown(serde_json::json!({"kind":"plugin","plugin":plugin,"event":event}))
    }
    pub fn as_plugin(&self) -> Option<PluginTrigger> {
        let Self::Unknown(value) = self else {
            return None;
        };
        if value["kind"] != "plugin" {
            return None;
        }
        let mut data = value.clone();
        data.as_object_mut()?.remove("kind");
        serde_json::from_value(data).ok()
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Schedule => "schedule",
            Self::Manual => "manual",
            Self::SlackMention { .. } => "slack_mention",
            Self::LinearAssigned { .. } => "linear_assigned",
            Self::GithubEvent { .. } => "github_event",
            Self::Webhook { .. } => "webhook",
            Self::Other(kind) => kind,
            Self::Unknown(value) => value["kind"].as_str().unwrap_or_default(),
        }
    }

    pub fn is_schedule(&self) -> bool {
        *self == Self::Schedule
    }
}

impl fmt::Display for AutomationTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for AutomationTrigger {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Schedule | Self::Manual | Self::Other(_) => {
                serializer.serialize_str(self.as_str())
            }
            Self::Unknown(value) => value.serialize(serializer),
            _ => Self::serialize(self, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationTrigger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if let Some(kind) = value.as_str() {
            return Ok(Self::from(kind));
        }
        match value["kind"].as_str() {
            Some(
                "schedule" | "manual" | "slack_mention" | "linear_assigned" | "github_event"
                | "webhook",
            ) => Self::deserialize(value).map_err(serde::de::Error::custom),
            Some(_) => Ok(Self::Unknown(value)),
            None => Err(serde::de::Error::custom("missing trigger kind")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutomationSafetyPolicy {
    pub max_minutes: u32,
    pub max_turns: u32,
    pub hourly_limit: u32,
    /// Provider IDs. An empty list requires approval for every sender.
    pub allowed_senders: Vec<String>,
    #[serde(deserialize_with = "approval_required")]
    pub require_approval_for_external_writes: bool,
}

fn approval_required<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    if bool::deserialize(d)? {
        Ok(true)
    } else {
        Err(serde::de::Error::custom(
            "external writes always require human approval",
        ))
    }
}

impl Default for AutomationSafetyPolicy {
    fn default() -> Self {
        Self {
            max_minutes: 30,
            max_turns: 40,
            hourly_limit: 4,
            allowed_senders: Vec::new(),
            require_approval_for_external_writes: true,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationSettings {
    #[serde(default, skip_serializing_if = "AutomationTrigger::is_schedule")]
    pub trigger: AutomationTrigger,
    #[serde(default, skip_serializing_if = "default_safety")]
    pub safety: AutomationSafetyPolicy,
}

fn default_safety(value: &AutomationSafetyPolicy) -> bool {
    *value == AutomationSafetyPolicy::default()
}

/// Flattened extension keeps Rust literals in existing schedule-only clients valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredAutomation<T> {
    #[serde(flatten)]
    pub automation: T,
    #[serde(flatten)]
    pub settings: AutomationSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationPatch {
    #[serde(flatten)]
    pub changes: UpdateAutomationRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<AutomationTrigger>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety: Option<AutomationSafetyPolicy>,
}

/// Origin and limits are a snapshot, including after the automation is edited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationOrigin {
    pub trigger: AutomationTrigger,
    pub author: String,
    pub channel: String,
    pub thread_url: String,
    pub max_minutes: u32,
    pub max_turns: u32,
    pub require_approval_for_external_writes: bool,
    pub status: IntakeStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeStatus {
    Admitted,
    AccessPending,
    Denied,
    RateLimited,
    MinuteLimit,
    TurnLimit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredRun")]
pub struct IntakeRun {
    #[serde(flatten)]
    pub run: AutomationRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<AutomationOrigin>,
}

// The legacy SQLite trigger column can only represent schedule/manual.
// Prefer the exact source snapshot when projecting an external run.
#[derive(Deserialize)]
struct StoredRun {
    #[serde(flatten)]
    run: AutomationRun,
    #[serde(default)]
    external: Option<AutomationOrigin>,
}

impl From<StoredRun> for IntakeRun {
    fn from(mut value: StoredRun) -> Self {
        if let Some(origin) = &value.external {
            value.run.trigger = origin.trigger.clone();
        }
        Self {
            run: value.run,
            external: value.external,
        }
    }
}

pub type ConfiguredAutomationView = ConfiguredAutomation<Automation<IntakeRun>>;
pub type ConfiguredAutomationList = AutomationList<ConfiguredAutomationView, IntakeRun>;
pub type ConfiguredAutomationDetail = AutomationDetail<ConfiguredAutomationView, IntakeRun>;

/// Normalized events accepted from the authenticated issue connectors.
/// Slack and webhook events have separate, authenticated entry points.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationEvent {
    LinearAssigned {
        event_id: String,
        author: String,
        team: String,
        assignee: String,
        #[serde(default)]
        labels: Vec<String>,
        issue: Value,
    },
    GithubEvent {
        event_id: String,
        author: String,
        repository: String,
        event: GithubAutomationEvent,
        pr: Value,
        #[serde(default)]
        check: Value,
    },
}

pub const AUTOMATION_WRITE_APPROVAL: &str = "/automations/writes/:turn/approval";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationWriteRequest {
    pub action: String,
    pub destination: String,
    pub contents: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationWriteDecision {
    pub approved: bool,
}

pub const AUTOMATION_WEBHOOK: &str = "/automations/:id/webhook";
pub const AUTOMATION_EVENT: &str = "/automations/:id/event";
pub const AUTOMATION_ACCESS: &str = "/automations/:id/access/:run";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationAccessDecision {
    pub approve: bool,
}

/// When an automation runs, as the app's schedule picker sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutomationSchedule {
    /// Every `minutes` (at least 5).
    Interval { minutes: u32 },
    /// Every day at `HH:MM`.
    Daily { time: String },
    /// Monday to Friday at `HH:MM`.
    Weekdays { time: String },
    /// `weekday` 0 (Sunday) to 6 (Saturday) at `HH:MM`.
    Weekly { weekday: u8, time: String },
    /// Once, at this instant.
    Once { at: DateTime<Utc> },
    /// An RFC 5545 rule without DTSTART.
    Custom { rrule: String },
    /// A kind this build does not know, kept verbatim.
    Other(Value),
}

/// The known shapes, as the server writes them.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum KnownSchedule {
    Interval { minutes: u32 },
    Daily { time: String },
    Weekdays { time: String },
    Weekly { weekday: u8, time: String },
    Once { at: DateTime<Utc> },
    Custom { rrule: String },
}

impl AutomationSchedule {
    /// The `kind` the schedule travels under.
    pub fn kind(&self) -> &str {
        match self {
            Self::Interval { .. } => "interval",
            Self::Daily { .. } => "daily",
            Self::Weekdays { .. } => "weekdays",
            Self::Weekly { .. } => "weekly",
            Self::Once { .. } => "once",
            Self::Custom { .. } => "custom",
            Self::Other(value) => value.get("kind").and_then(Value::as_str).unwrap_or(""),
        }
    }

    fn known(&self) -> Option<KnownSchedule> {
        Some(match self.clone() {
            Self::Interval { minutes } => KnownSchedule::Interval { minutes },
            Self::Daily { time } => KnownSchedule::Daily { time },
            Self::Weekdays { time } => KnownSchedule::Weekdays { time },
            Self::Weekly { weekday, time } => KnownSchedule::Weekly { weekday, time },
            Self::Once { at } => KnownSchedule::Once { at },
            Self::Custom { rrule } => KnownSchedule::Custom { rrule },
            Self::Other(_) => return None,
        })
    }
}

impl From<KnownSchedule> for AutomationSchedule {
    fn from(known: KnownSchedule) -> Self {
        match known {
            KnownSchedule::Interval { minutes } => Self::Interval { minutes },
            KnownSchedule::Daily { time } => Self::Daily { time },
            KnownSchedule::Weekdays { time } => Self::Weekdays { time },
            KnownSchedule::Weekly { weekday, time } => Self::Weekly { weekday, time },
            KnownSchedule::Once { at } => Self::Once { at },
            KnownSchedule::Custom { rrule } => Self::Custom { rrule },
        }
    }
}

impl Serialize for AutomationSchedule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match (self.known(), self) {
            (Some(known), _) => known.serialize(serializer),
            (None, Self::Other(value)) => value.serialize(serializer),
            (None, _) => unreachable!("only Other has no known shape"),
        }
    }
}

impl<'de> Deserialize<'de> for AutomationSchedule {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let known = matches!(
            kind,
            "interval" | "daily" | "weekdays" | "weekly" | "once" | "custom"
        );
        if !known {
            return Ok(Self::Other(value));
        }
        KnownSchedule::deserialize(value)
            .map(Self::from)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    pub id: AutomationRunId,
    pub automation_id: AutomationId,
    pub scheduled_for: DateTime<Utc>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub trigger: AutomationTrigger,
    pub outcome: AutomationOutcome,
    #[serde(default)]
    pub session_id: Option<TaskId>,
    #[serde(default)]
    pub task_run_id: Option<RunId>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub read_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(deserialize = "R: Deserialize<'de>"))]
pub struct Automation<R = AutomationRun> {
    pub id: AutomationId,
    pub project_id: ProjectId,
    pub project_name: String,
    pub name: String,
    pub prompt: String,
    pub schedule: AutomationSchedule,
    /// IANA time zone name the schedule's wall-clock times are read in.
    pub timezone: String,
    /// `None` runs with the app's default agent.
    #[serde(default)]
    pub executor_profile: Option<ExecutorProfileId>,
    pub use_worktree: bool,
    pub reuse_session: bool,
    #[serde(default)]
    pub session_id: Option<TaskId>,
    #[serde(default)]
    pub precheck_command: Option<String>,
    pub precheck_timeout_secs: i64,
    pub notify: AutomationNotify,
    pub missed_run_grace_minutes: i64,
    pub enabled: bool,
    /// A one-off automation after its run.
    pub completed: bool,
    #[serde(default)]
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub last_run: Option<R>,
    #[serde(default)]
    pub unread: bool,
    /// Every session this automation has run in.
    #[serde(default)]
    pub session_ids: Vec<TaskId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(deserialize = "A: Deserialize<'de>, R: Deserialize<'de>"))]
pub struct AutomationList<A = Automation, R = AutomationRun> {
    pub automations: Vec<A>,
    /// Sessions whose last run is not delivered to the inbox: read for the UI.
    #[serde(default)]
    pub quiet_session_ids: Vec<TaskId>,
    /// The latest run of each session an automation ran in.
    #[serde(default)]
    pub session_runs: Vec<R>,
}

impl<A, R> Default for AutomationList<A, R> {
    fn default() -> Self {
        Self {
            automations: Vec::new(),
            quiet_session_ids: Vec::new(),
            session_runs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(deserialize = "A: Deserialize<'de>, R: Deserialize<'de>"))]
pub struct AutomationDetail<A = Automation, R = AutomationRun> {
    pub automation: A,
    /// Newest first, at most 50.
    #[serde(default)]
    pub runs: Vec<R>,
}

fn missing_schedule() -> AutomationSchedule {
    AutomationSchedule::Other(Value::Null)
}

/// `POST /rpc/automations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAutomationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed_run_grace_minutes: Option<i64>,
    pub project_id: ProjectId,
    pub prompt: String,
    #[serde(default = "missing_schedule")]
    pub schedule: AutomationSchedule,
    #[serde(default)]
    pub timezone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub executor_profile: Option<ExecutorProfileId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_worktree: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_session: Option<bool>,
    /// Continue this existing session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<TaskId>,
    #[serde(default)]
    pub precheck_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck_timeout_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<AutomationNotify>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// `PATCH /rpc/automations/:id`: only the fields present change.
/// `executor_profile` and `precheck_command` take an explicit `null` to clear.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAutomationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<AutomationSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub executor_profile: Option<Option<ExecutorProfileId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_worktree: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_session: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub precheck_command: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<AutomationNotify>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck_timeout_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed_run_grace_minutes: Option<i64>,
}

impl UpdateAutomationRequest {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn automation_json() -> Value {
        json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "project_id": "00000000-0000-0000-0000-000000000002",
            "project_name": "chro",
            "name": "Morning check",
            "prompt": "Check CI",
            "schedule": {"kind": "weekdays", "time": "09:00"},
            "timezone": "Asia/Tokyo",
            "executor_profile": {"executor": "CODEX", "variant": null, "model": "gpt-5.5", "reasoning_effort": "high"},
            "use_worktree": true,
            "reuse_session": true,
            "session_id": null,
            "precheck_command": null,
            "precheck_timeout_secs": 60,
            "notify": "reported",
            "missed_run_grace_minutes": 720,
            "enabled": true,
            "completed": false,
            "next_run_at": "2026-12-01T00:00:00Z",
            "created_at": "2026-11-29T00:00:00Z",
            "updated_at": "2026-11-29T00:00:00Z",
            "last_run": {
                "id": "00000000-0000-0000-0000-000000000003",
                "automation_id": "00000000-0000-0000-0000-000000000001",
                "scheduled_for": "2026-11-30T00:00:00Z",
                "started_at": "2026-11-30T00:00:05Z",
                "finished_at": null,
                "trigger": "schedule",
                "outcome": "running",
                "session_id": "00000000-0000-0000-0000-000000000004",
                "task_run_id": null,
                "detail": null,
                "read_at": null
            },
            "unread": false,
            "session_ids": ["00000000-0000-0000-0000-000000000004"]
        })
    }

    #[test]
    fn an_automation_reads_from_the_server_shape() {
        let automation: Automation = serde_json::from_value(automation_json()).unwrap();
        assert_eq!(
            automation.schedule,
            AutomationSchedule::Weekdays {
                time: "09:00".into()
            }
        );
        assert_eq!(automation.notify, AutomationNotify::Reported);
        let run = automation.last_run.unwrap();
        assert_eq!(run.outcome, AutomationOutcome::Running);
        assert_eq!(run.trigger, AutomationTrigger::Schedule);
        assert_eq!(
            automation.executor_profile.unwrap().model.as_deref(),
            Some("gpt-5.5")
        );
    }

    #[test]
    fn values_from_a_newer_server_survive_a_round_trip() {
        let mut value = automation_json();
        value["notify"] = json!("digest");
        value["schedule"] = json!({"kind": "on_push", "branch": "main"});
        value["last_run"]["outcome"] = json!("deferred");
        let automation: Automation = serde_json::from_value(value).unwrap();
        assert_eq!(automation.notify, AutomationNotify::Other("digest".into()));
        assert_eq!(automation.schedule.kind(), "on_push");
        assert_eq!(
            automation.last_run.as_ref().unwrap().outcome,
            AutomationOutcome::Other("deferred".into())
        );
        let back = serde_json::to_value(&automation).unwrap();
        assert_eq!(back["notify"], "digest");
        assert_eq!(
            back["schedule"],
            json!({"kind": "on_push", "branch": "main"})
        );
        assert_eq!(back["last_run"]["outcome"], "deferred");
    }

    #[test]
    fn a_known_kind_with_a_bad_field_is_still_an_error() {
        let value = json!({"kind": "weekly", "weekday": "monday", "time": "09:00"});
        assert!(serde_json::from_value::<AutomationSchedule>(value).is_err());
    }

    #[test]
    fn schedules_serialize_with_their_kind() {
        let schedules = [
            (
                AutomationSchedule::Interval { minutes: 30 },
                json!({"kind": "interval", "minutes": 30}),
            ),
            (
                AutomationSchedule::Weekly {
                    weekday: 1,
                    time: "09:00".into(),
                },
                json!({"kind": "weekly", "weekday": 1, "time": "09:00"}),
            ),
            (
                AutomationSchedule::Once {
                    at: "2026-12-01T00:00:00Z".parse().unwrap(),
                },
                json!({"kind": "once", "at": "2026-12-01T00:00:00Z"}),
            ),
            (
                AutomationSchedule::Custom {
                    rrule: "FREQ=DAILY".into(),
                },
                json!({"kind": "custom", "rrule": "FREQ=DAILY"}),
            ),
        ];
        for (schedule, wire) in schedules {
            assert_eq!(serde_json::to_value(&schedule).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<AutomationSchedule>(wire).unwrap(),
                schedule
            );
        }
    }

    #[test]
    fn an_update_sends_only_what_changed_and_null_clears() {
        let patch = UpdateAutomationRequest {
            enabled: Some(false),
            precheck_command: Some(None),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&patch).unwrap(),
            json!({"enabled": false, "precheck_command": null})
        );
        assert!(UpdateAutomationRequest::default().is_empty());
    }

    #[test]
    fn a_create_request_omits_unset_options() {
        let request = CreateAutomationRequest {
            missed_run_grace_minutes: None,
            project_id: ProjectId::from_uuid(uuid::Uuid::nil()),
            prompt: "Check CI".into(),
            schedule: AutomationSchedule::Daily {
                time: "09:00".into(),
            },
            timezone: "UTC".into(),
            name: None,
            executor_profile: None,
            use_worktree: Some(true),
            reuse_session: Some(true),
            session_id: None,
            precheck_command: None,
            precheck_timeout_secs: None,
            notify: Some(AutomationNotify::Reported),
            enabled: None,
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "project_id": "00000000-0000-0000-0000-000000000000",
                "prompt": "Check CI",
                "schedule": {"kind": "daily", "time": "09:00"},
                "timezone": "UTC",
                "executor_profile": null,
                "use_worktree": true,
                "reuse_session": true,
                "precheck_command": null,
                "notify": "reported"
            })
        );
    }

    #[test]
    fn scheduled_views_keep_the_legacy_wire_shape() {
        let old = automation_json();
        let definition: ConfiguredAutomationView = serde_json::from_value(old.clone()).unwrap();
        assert!(definition.settings.trigger.is_schedule());
        let safety = &definition.settings.safety;
        assert_eq!(
            (safety.max_minutes, safety.max_turns, safety.hourly_limit),
            (30, 40, 4)
        );
        assert!(safety.require_approval_for_external_writes);
        // Both projections apply the existing profile serializer, which
        // omits an absent variant even when the input spelled it as null.
        let legacy: Automation = serde_json::from_value(old).unwrap();
        assert_eq!(
            serde_json::to_value(definition).unwrap(),
            serde_json::to_value(legacy).unwrap()
        );
        assert_eq!(
            serde_json::to_value(AutomationTrigger::Manual).unwrap(),
            "manual"
        );
    }

    #[test]
    fn trigger_shapes_round_trip_and_approval_cannot_be_disabled() {
        for trigger in [
            json!({"kind":"webhook","key_id":"errors","payload_pointer":"/data"}),
            json!({"kind":"github_event","repository":"a/b","event":{"kind":"pr_check_failed"}}),
            json!({"kind":"github_event","repository":"a/b","event":{"kind":"label_added","label":"go"}}),
            json!({"kind":"linear_assigned","team":"ENG","assignee":"user","label":null}),
            json!({"kind":"slack_mention","workspace":"T","channel":"C","mention":null,"continue_thread":true}),
            json!({"kind":"future","extra":7}),
        ] {
            let value: AutomationTrigger = serde_json::from_value(trigger.clone()).unwrap();
            assert_eq!(serde_json::to_value(value).unwrap(), trigger);
        }
        assert!(serde_json::from_value::<AutomationSafetyPolicy>(
            json!({"require_approval_for_external_writes":false})
        )
        .is_err());
    }
}

/// Collection routes relative to /rpc. DELETE appends the workspace or key id.
pub const AUTOMATION_SLACK_CONNECTIONS: &str = "/automation-slack-connections";
pub const AUTOMATION_WEBHOOK_KEYS: &str = "/automation-webhook-keys";

/// A saved Socket Mode configuration. Presence does not imply a live socket.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutomationSlackConnection {
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    pub has_bot_token: bool,
    pub last_received_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SaveAutomationSlackConnection {
    #[serde(default)]
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    pub app_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
}

impl fmt::Debug for SaveAutomationSlackConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveAutomationSlackConnection")
            .field("workspace", &self.workspace)
            .field("app_token", &"[redacted]")
            .field("bot_token", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutomationWebhookKey {
    pub key_id: String,
    pub masked_secret: String,
    pub last_received_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SaveAutomationWebhookKey {
    pub key_id: String,
    pub secret: String,
}

impl fmt::Debug for SaveAutomationWebhookKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveAutomationWebhookKey")
            .field("key_id", &self.key_id)
            .field("secret", &"[redacted]")
            .finish()
    }
}
