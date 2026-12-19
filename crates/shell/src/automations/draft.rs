//! The create/edit dialog's form state and its translation to and from the
//! contract. Every repeat kind keeps its own fields, so switching 毎日 → 毎週
//! → 毎日 does not lose the time the user typed.

use backend_protocol::{
    Automation, AutomationNotify, AutomationSchedule, CreateAutomationRequest, ExecutorProfileId,
    Project, ProjectId, TaskId, UpdateAutomationRequest,
};
use chrono::{DateTime, NaiveDate, Utc};

use super::format::{parse_timezone, zoned_parts, zoned_wall_time_to_utc};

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftError {
    PromptRequired,
    ProjectRequired,
    IntervalTooShort,
    TimeInvalid,
    OnceInPast,
    RruleInvalid,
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
    }
}

/// The draft an existing automation edits.
pub(crate) fn draft_from_automation(
    automation: &Automation,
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
pub(crate) fn validate_draft(draft: &AutomationDraft, now: DateTime<Utc>) -> Vec<DraftError> {
    let mut errors = Vec::new();
    if draft.prompt.trim().is_empty() {
        errors.push(DraftError::PromptRequired);
    }
    if let Err(error) = draft_schedule(draft, now) {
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

/// The create request, or `None` while the draft is invalid.
pub(crate) fn create_request_from_draft(
    draft: &AutomationDraft,
    now: DateTime<Utc>,
) -> Option<CreateAutomationRequest> {
    let schedule = draft_schedule(draft, now).ok()?;
    let project_id = draft.project_id?;
    let prompt = draft.prompt.trim();
    if prompt.is_empty() {
        return None;
    }
    Some(CreateAutomationRequest {
        missed_run_grace_minutes: None,
        project_id,
        prompt: prompt.to_owned(),
        schedule,
        timezone: draft.timezone.clone(),
        name: None,
        executor_profile: draft.executor_profile.clone(),
        use_worktree: Some(draft.use_worktree),
        reuse_session: Some(!draft.new_session_each_run),
        session_id: draft.session_id,
        precheck_command: precheck(draft),
        precheck_timeout_secs: None,
        notify: Some(draft.notify.clone()),
        enabled: None,
    })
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
/// while the draft is invalid; an empty request when nothing changed.
pub(crate) fn update_request_from_draft(
    draft: &AutomationDraft,
    original: &Automation,
    now: DateTime<Utc>,
) -> Option<UpdateAutomationRequest> {
    let create = create_request_from_draft(draft, now)?;
    let mut patch = UpdateAutomationRequest::default();
    if create.project_id != original.project_id {
        patch.project_id = Some(create.project_id);
    }
    if create.prompt != original.prompt {
        patch.prompt = Some(create.prompt);
    }
    if create.schedule != original.schedule {
        patch.schedule = Some(create.schedule);
    }
    if create.timezone != original.timezone {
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
    Some(patch)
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
        .unwrap();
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
            let edit = draft_from_automation(&original, now());
            let patch = update_request_from_draft(&edit, &original, now()).unwrap();
            assert!(patch.is_empty(), "{patch:?}");
        }
    }

    #[test]
    fn an_edit_patches_only_what_changed() {
        let mut original = automation();
        original.prompt = "Check dependencies.".into();
        let mut edit = draft_from_automation(&original, now());
        edit.time = "10:00".into();
        edit.notify = AutomationNotify::Always;
        edit.precheck_command = "test -f go".into();
        let patch = update_request_from_draft(&edit, &original, now()).unwrap();
        assert_eq!(
            patch,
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
}
