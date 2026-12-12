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

open_enum! {
    /// What started a run.
    AutomationTrigger {
        Schedule => "schedule",
        Manual => "manual",
    }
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
pub struct Automation {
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
    pub last_run: Option<AutomationRun>,
    #[serde(default)]
    pub unread: bool,
    /// Every session this automation has run in.
    #[serde(default)]
    pub session_ids: Vec<TaskId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationList {
    pub automations: Vec<Automation>,
    /// Sessions whose last run is not delivered to the inbox: read for the UI.
    #[serde(default)]
    pub quiet_session_ids: Vec<TaskId>,
    /// The latest run of each session an automation ran in.
    #[serde(default)]
    pub session_runs: Vec<AutomationRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationDetail {
    pub automation: Automation,
    /// Newest first, at most 50.
    #[serde(default)]
    pub runs: Vec<AutomationRun>,
}

/// `POST /rpc/automations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAutomationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed_run_grace_minutes: Option<i64>,
    pub project_id: ProjectId,
    pub prompt: String,
    pub schedule: AutomationSchedule,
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
}
