//! How the automations tab, the session tree, the header chip and the inbox
//! read the automation list.

use std::collections::HashMap;

use backend_protocol::{Automation, AutomationOrigin, AutomationRun, AutomationSettings, TaskId};
use chrono::{DateTime, Utc};
use ui_core::i18n::TranslationKey as T;

use super::format::{
    outcome_label, outcome_tone, relative_run_time, run_day_label, schedule_label, FormatContext,
    OutcomeTone,
};
use super::intake::{intake_status_label, localized, trigger_summary, IntakeTone};

/// The automations tab's groups, as indices into the list.
pub(crate) struct AutomationGroups {
    /// Enabled ones by next run, then paused ones.
    pub(crate) scheduled: Vec<usize>,
    /// One-off automations that have run, most recent first.
    pub(crate) completed: Vec<usize>,
}

/// One row of the automations tab, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutomationListEntry {
    /// A group's heading.
    Group(T),
    /// The automation at this index of the list.
    Automation(usize),
}

fn last_activity(automation: &Automation) -> DateTime<Utc> {
    automation
        .last_run
        .as_ref()
        .map(|run| run.started_at.unwrap_or(run.scheduled_for))
        .unwrap_or(automation.updated_at)
}

pub(crate) fn group_automations(automations: &[Automation]) -> AutomationGroups {
    let mut enabled = Vec::new();
    let mut paused = Vec::new();
    let mut completed = Vec::new();
    for (index, automation) in automations.iter().enumerate() {
        if automation.completed {
            completed.push(index);
        } else if automation.enabled {
            enabled.push(index);
        } else {
            paused.push(index);
        }
    }
    // An enabled automation without a next run sorts last among the enabled.
    let next = |index: &usize| {
        let automation = &automations[*index];
        (automation.next_run_at.is_none(), automation.next_run_at)
    };
    enabled.sort_by(|a, b| {
        next(a)
            .cmp(&next(b))
            .then_with(|| automations[*a].name.cmp(&automations[*b].name))
    });
    paused.sort_by(|a, b| automations[*a].name.cmp(&automations[*b].name));
    completed.sort_by_key(|index| std::cmp::Reverse(last_activity(&automations[*index])));
    enabled.extend(paused);
    AutomationGroups {
        scheduled: enabled,
        completed,
    }
}

/// The tab's rows: each non-empty group's heading, then its automations.
pub(crate) fn automation_list_entries(automations: &[Automation]) -> Vec<AutomationListEntry> {
    let groups = group_automations(automations);
    let mut entries = Vec::with_capacity(automations.len() + 2);
    for (label, members) in [
        (T::AutomationsGroupScheduled, groups.scheduled),
        (T::AutomationsGroupCompleted, groups.completed),
    ] {
        if members.is_empty() {
            continue;
        }
        entries.push(AutomationListEntry::Group(label));
        entries.extend(members.into_iter().map(AutomationListEntry::Automation));
    }
    entries
}

/// The left panel's count: automations that will run again on their own.
pub(crate) fn enabled_automation_count(automations: &[Automation]) -> usize {
    automations
        .iter()
        .filter(|automation| automation.enabled && !automation.completed)
        .count()
}

/// The automation each session belongs to: the session it continues and
/// every session it ran in.
pub(crate) fn automations_by_session(automations: &[Automation]) -> HashMap<TaskId, usize> {
    let mut by_session = HashMap::new();
    for (index, automation) in automations.iter().enumerate() {
        for id in automation
            .session_ids
            .iter()
            .chain(automation.session_id.iter())
        {
            by_session.insert(*id, index);
        }
    }
    by_session
}

/// The session an automation's row opens: the one it continues, else the
/// one it ran in last. `None` before its first run.
pub(crate) fn automation_session_id(automation: &Automation) -> Option<TaskId> {
    automation
        .session_id
        .or_else(|| automation.last_run.as_ref().and_then(|run| run.session_id))
        .or_else(|| automation.session_ids.last().copied())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutomationRowState {
    Scheduled,
    Paused,
    Completed,
}

pub(crate) fn automation_row_state(automation: &Automation) -> AutomationRowState {
    if automation.completed {
        AutomationRowState::Completed
    } else if automation.enabled {
        AutomationRowState::Scheduled
    } else {
        AutomationRowState::Paused
    }
}

/// Whether an automation waits for an event rather than a time.
pub(crate) fn is_external(settings: Option<&AutomationSettings>) -> bool {
    settings.is_some_and(|settings| !settings.trigger.is_schedule())
}

/// The row's "next" column: when it runs next, that it is waiting for its
/// event, that it is paused, or, once completed, when it ran.
pub(crate) fn automation_next_label(
    automation: &Automation,
    settings: Option<&AutomationSettings>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    if automation.completed {
        return automation
            .last_run
            .as_ref()
            .map(|run| relative_run_time(run.started_at.unwrap_or(run.scheduled_for), now, context))
            .unwrap_or_default();
    }
    if !automation.enabled {
        return context.t(T::AutomationPaused);
    }
    if is_external(settings) {
        return localized(context.locale, "待機中", "Listening").to_owned();
    }
    automation
        .next_run_at
        .map(|next| relative_run_time(next, now, context))
        .unwrap_or_default()
}

/// The row's last-result column: "報告あり · 今日", or what became of an
/// external request ("承認待ち · 4分前", a safety limit) when that is what
/// the owner needs to see. `origin` is the last run's.
pub(crate) fn automation_last_result(
    automation: &Automation,
    origin: Option<&AutomationOrigin>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> Option<(OutcomeTone, String)> {
    let run = automation.last_run.as_ref()?;
    let (tone, label) = match origin.and_then(|o| intake_status_label(o.status, context.locale)) {
        Some((tone, label)) => (
            match tone {
                IntakeTone::Attention => OutcomeTone::Attention,
                IntakeTone::Stopped => OutcomeTone::Failed,
                IntakeTone::Quiet => OutcomeTone::Quiet,
            },
            label,
        ),
        None => (
            outcome_tone(&run.outcome),
            outcome_label(&run.outcome, context.locale),
        ),
    };
    // A completed row already shows when it ran in the next column.
    if automation.completed {
        return Some((tone, label.to_owned()));
    }
    let day = run_day_label(run.started_at.unwrap_or(run.scheduled_for), now, context);
    Some((tone, format!("{label} · {day}")))
}

/// The row's second line: its schedule or what event it listens for, where
/// it runs, which agent, and what is not the default (a precheck, a fresh
/// session every run).
pub(crate) fn automation_subtitle(
    automation: &Automation,
    settings: Option<&AutomationSettings>,
    context: &FormatContext,
    project: &str,
    agent: &str,
) -> String {
    let trigger = settings.and_then(|settings| trigger_summary(&settings.trigger, context.locale));
    let external = trigger.is_some();
    let mut parts = vec![
        trigger.unwrap_or_else(|| schedule_label(&automation.schedule, context)),
        project.to_owned(),
        agent.to_owned(),
    ];
    if external {
        parts.retain(|part| !part.is_empty());
        return parts.join(" · ");
    }
    if automation.precheck_command.is_some() {
        parts.push(context.t(T::AutomationPrecheck));
    }
    if !automation.reuse_session {
        parts.push(context.t(T::AutomationNewSessionEachRunShort));
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

/// The session header chip: "平日 9:00 · 次回 月 9:00", paused, or done.
pub(crate) fn schedule_chip_label(
    automation: &Automation,
    settings: Option<&AutomationSettings>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    // An event's automation has no next run: its chip names the event.
    if let Some(summary) =
        settings.and_then(|settings| trigger_summary(&settings.trigger, context.locale))
    {
        return if automation.enabled {
            summary
        } else {
            context.t_with(T::AutomationChipPaused, &[("schedule", &summary)])
        };
    }
    let schedule = schedule_label(&automation.schedule, context);
    if automation.completed {
        return context.t_with(T::AutomationChipCompleted, &[("schedule", &schedule)]);
    }
    match automation.next_run_at.filter(|_| automation.enabled) {
        Some(next) => context.t_with(
            T::AutomationChipNext,
            &[
                ("schedule", &schedule),
                ("next", &relative_run_time(next, now, context)),
            ],
        ),
        None => context.t_with(T::AutomationChipPaused, &[("schedule", &schedule)]),
    }
}

/// The latest run of each session.
pub(crate) fn runs_by_session(runs: &[AutomationRun]) -> HashMap<TaskId, usize> {
    runs.iter()
        .enumerate()
        .filter_map(|(index, run)| run.session_id.map(|session| (session, index)))
        .collect()
}

/// The inbox card's line: "自動実行 · 平日 9:00 · 今日 9:00 の回". `run` is
/// the card's session's own latest run, not the automation's: with a new
/// session per run an older card keeps naming the run it shows.
pub(crate) fn automation_inbox_line(
    automation: &Automation,
    run: Option<&AutomationRun>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> Option<String> {
    let run = run?;
    Some(context.t_with(
        T::AutomationInboxLine,
        &[
            ("schedule", &schedule_label(&automation.schedule, context)),
            ("run", &relative_run_time(run.scheduled_for, now, context)),
        ],
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use backend_protocol::{
        AutomationNotify, AutomationOutcome, AutomationSchedule, AutomationTrigger,
        BaseCodingAgent, ExecutorProfileId,
    };
    use ui_core::i18n::Locale;

    use super::*;
    use crate::automations::format::tests::at;

    pub(crate) fn id<T: std::str::FromStr>(n: u32) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()
    }

    pub(crate) fn run() -> AutomationRun {
        AutomationRun {
            id: id(901),
            automation_id: id(1),
            scheduled_for: at("2026-11-29T00:00:00Z"),
            started_at: Some(at("2026-11-29T00:00:05Z")),
            finished_at: Some(at("2026-11-29T00:03:00Z")),
            trigger: AutomationTrigger::Schedule,
            outcome: AutomationOutcome::Reported,
            session_id: Some(id(101)),
            task_run_id: Some(id(201)),
            detail: None,
            read_at: None,
            created_at: None,
        }
    }

    pub(crate) fn automation() -> Automation {
        Automation {
            id: id(1),
            project_id: id(301),
            project_name: "chro-orig".into(),
            name: "Dependency check".into(),
            prompt: "List dependencies with security fixes.".into(),
            schedule: AutomationSchedule::Weekdays {
                time: "09:00".into(),
            },
            timezone: "Asia/Tokyo".into(),
            executor_profile: Some(ExecutorProfileId {
                executor: BaseCodingAgent::Codex,
                variant: None,
                model: None,
                reasoning_effort: None,
                speed: None,
            }),
            use_worktree: true,
            reuse_session: true,
            session_id: Some(id(101)),
            precheck_command: None,
            precheck_timeout_secs: 60,
            notify: AutomationNotify::Reported,
            missed_run_grace_minutes: 720,
            enabled: true,
            completed: false,
            next_run_at: Some(at("2026-11-30T00:00:00Z")),
            created_at: at("2026-11-20T00:00:00Z"),
            updated_at: at("2026-11-29T00:03:00Z"),
            last_run: Some(run()),
            unread: true,
            session_ids: vec![id(101)],
        }
    }

    fn now() -> DateTime<Utc> {
        at("2026-11-29T01:00:00Z")
    }

    fn ja() -> FormatContext {
        FormatContext::new(Locale::Ja, "Asia/Tokyo")
    }

    #[test]
    fn enabled_ones_sort_by_next_run_then_paused_and_completed_apart() {
        let with = |n: u32, change: &dyn Fn(&mut Automation)| {
            let mut automation = automation();
            automation.id = id(n);
            change(&mut automation);
            automation
        };
        let later = with(2, &|a| a.next_run_at = Some(at("2026-12-01T00:00:00Z")));
        let sooner = with(3, &|a| a.next_run_at = Some(at("2026-11-29T17:00:00Z")));
        let paused = with(4, &|a| {
            a.enabled = false;
            a.next_run_at = None;
        });
        let done_old = with(5, &|a| {
            a.completed = true;
            a.next_run_at = None;
            a.last_run.as_mut().unwrap().started_at = Some(at("2026-11-20T00:00:00Z"));
        });
        let done_new = with(6, &|a| {
            a.completed = true;
            a.next_run_at = None;
            a.last_run.as_mut().unwrap().started_at = Some(at("2026-11-27T09:00:00Z"));
        });
        let all = [paused, done_old, later, done_new, sooner];
        let groups = group_automations(&all);
        let ids = |list: &[usize]| list.iter().map(|index| all[*index].id).collect::<Vec<_>>();
        assert_eq!(ids(&groups.scheduled), vec![id(3), id(2), id(4)]);
        assert_eq!(ids(&groups.completed), vec![id(6), id(5)]);

        assert_eq!(
            automation_list_entries(&all),
            [
                AutomationListEntry::Group(T::AutomationsGroupScheduled),
                AutomationListEntry::Automation(4),
                AutomationListEntry::Automation(2),
                AutomationListEntry::Automation(0),
                AutomationListEntry::Group(T::AutomationsGroupCompleted),
                AutomationListEntry::Automation(3),
                AutomationListEntry::Automation(1),
            ]
        );
    }

    #[test]
    fn an_empty_group_has_no_heading() {
        let only = [automation()];
        assert_eq!(
            automation_list_entries(&only),
            [
                AutomationListEntry::Group(T::AutomationsGroupScheduled),
                AutomationListEntry::Automation(0),
            ]
        );
        assert!(automation_list_entries(&[]).is_empty());
    }

    #[test]
    fn only_automations_that_run_again_are_counted() {
        let mut paused = automation();
        paused.enabled = false;
        let mut done = automation();
        done.completed = true;
        assert_eq!(enabled_automation_count(&[automation(), paused, done]), 1);
    }

    #[test]
    fn every_session_an_automation_ran_in_or_continues_maps_to_it() {
        let mut a = automation();
        a.session_id = Some(id(13));
        a.session_ids = vec![id(11), id(12)];
        let mut b = automation();
        b.id = id(2);
        b.session_id = None;
        b.session_ids = vec![];
        let by_session = automations_by_session(&[a, b]);
        let mut keys: Vec<TaskId> = by_session.keys().copied().collect();
        keys.sort();
        assert_eq!(keys, vec![id(11), id(12), id(13)]);
        assert_eq!(by_session[&id(11)], 0);
    }

    #[test]
    fn a_row_opens_the_continued_session_else_the_last_runs() {
        let mut kept = automation();
        kept.session_id = Some(id(50));
        assert_eq!(automation_session_id(&kept), Some(id(50)));
        let mut last = automation();
        last.session_id = None;
        last.last_run.as_mut().unwrap().session_id = Some(id(51));
        assert_eq!(automation_session_id(&last), Some(id(51)));
        let mut none = automation();
        none.session_id = None;
        none.last_run = None;
        none.session_ids.clear();
        assert_eq!(automation_session_id(&none), None);
    }

    #[test]
    fn the_next_column_shows_the_next_run_paused_or_when_it_ran() {
        assert_eq!(
            automation_next_label(&automation(), None, now(), &ja()),
            "明日 9:00"
        );
        let mut paused = automation();
        paused.enabled = false;
        paused.next_run_at = None;
        assert_eq!(
            automation_next_label(&paused, None, now(), &ja()),
            "一時停止中"
        );
        let mut done = automation();
        done.completed = true;
        done.next_run_at = None;
        done.last_run.as_mut().unwrap().started_at = Some(at("2026-11-27T09:00:00Z"));
        assert_eq!(
            automation_next_label(&done, None, now(), &ja()),
            "11/27 18:00"
        );
    }

    #[test]
    fn the_last_result_carries_its_day_except_once_completed() {
        assert_eq!(
            automation_last_result(&automation(), None, now(), &ja()),
            Some((OutcomeTone::Reported, "報告あり · 今日".into()))
        );
        let mut skipped = automation();
        let run = skipped.last_run.as_mut().unwrap();
        run.outcome = AutomationOutcome::SkippedPrecheck;
        run.started_at = None;
        run.scheduled_for = at("2026-11-17T00:00:00Z");
        assert_eq!(
            automation_last_result(&skipped, None, now(), &ja()),
            Some((OutcomeTone::Quiet, "スキップ · 11/17".into()))
        );
        let mut done = automation();
        done.completed = true;
        assert_eq!(
            automation_last_result(&done, None, now(), &ja()),
            Some((OutcomeTone::Reported, "報告あり".into()))
        );
        let mut never = automation();
        never.last_run = None;
        assert_eq!(automation_last_result(&never, None, now(), &ja()), None);
    }

    fn slack_settings() -> AutomationSettings {
        AutomationSettings {
            trigger: AutomationTrigger::SlackMention {
                workspace: "T1".into(),
                channel: "eng-requests".into(),
                mention: Some("@chro".into()),
                continue_thread: true,
            },
            safety: Default::default(),
        }
    }

    #[test]
    fn an_external_row_listens_and_names_its_event() {
        let settings = slack_settings();
        let mut listening = automation();
        listening.precheck_command = Some("git fetch -q".into());
        assert_eq!(
            automation_next_label(&listening, Some(&settings), now(), &ja()),
            "待機中"
        );
        assert_eq!(
            automation_subtitle(&listening, Some(&settings), &ja(), "chro", "Claude Code"),
            "Slack · #eng-requests で @chro · chro · Claude Code",
            "schedule-only details stay off an event's line"
        );
        listening.enabled = false;
        assert_eq!(
            automation_next_label(&listening, Some(&settings), now(), &ja()),
            "一時停止中"
        );
        assert!(
            schedule_chip_label(&listening, Some(&settings), now(), &ja())
                .starts_with("Slack · #eng-requests で @chro")
        );
        listening.enabled = true;
        listening.next_run_at = None;
        assert_eq!(
            schedule_chip_label(&listening, Some(&settings), now(), &ja()),
            "Slack · #eng-requests で @chro",
            "an event's chip names the event, not an inert schedule"
        );
    }

    #[test]
    fn a_held_sender_or_a_limit_reads_over_the_outcome() {
        let origin = |status| AutomationOrigin {
            trigger: slack_settings().trigger,
            author: "U1".into(),
            channel: "eng-requests".into(),
            thread_url: String::new(),
            max_minutes: 30,
            max_turns: 40,
            require_approval_for_external_writes: true,
            status,
        };
        let held = origin(backend_protocol::IntakeStatus::AccessPending);
        assert_eq!(
            automation_last_result(&automation(), Some(&held), now(), &ja()),
            Some((OutcomeTone::Attention, "承認待ち · 今日".into()))
        );
        let stopped = origin(backend_protocol::IntakeStatus::TurnLimit);
        assert_eq!(
            automation_last_result(&automation(), Some(&stopped), now(), &ja())
                .map(|(tone, _)| tone),
            Some(OutcomeTone::Failed)
        );
        let admitted = origin(backend_protocol::IntakeStatus::Admitted);
        assert_eq!(
            automation_last_result(&automation(), Some(&admitted), now(), &ja()),
            Some((OutcomeTone::Reported, "報告あり · 今日".into()))
        );
    }

    #[test]
    fn the_subtitle_adds_what_differs_from_the_defaults() {
        assert_eq!(
            automation_subtitle(&automation(), None, &ja(), "chro-orig", "Codex"),
            "平日 9:00 · chro-orig · Codex"
        );
        let mut custom = automation();
        custom.schedule = AutomationSchedule::Daily {
            time: "02:00".into(),
        };
        custom.precheck_command = Some("git fetch -q".into());
        custom.reuse_session = false;
        assert_eq!(
            automation_subtitle(&custom, None, &ja(), "chro-orig", "Codex"),
            "毎日 2:00 · chro-orig · Codex · 実行前チェック · 毎回新しいセッション"
        );
    }

    #[test]
    fn the_chip_reads_the_schedule_with_the_next_run_paused_or_done() {
        assert_eq!(
            schedule_chip_label(&automation(), None, now(), &ja()),
            "平日 9:00 · 次回 明日 9:00"
        );
        let mut paused = automation();
        paused.enabled = false;
        paused.next_run_at = None;
        assert_eq!(
            schedule_chip_label(&paused, None, now(), &ja()),
            "平日 9:00 · 一時停止中"
        );
        let mut done = automation();
        done.schedule = AutomationSchedule::Once {
            at: at("2026-11-27T09:00:00Z"),
        };
        done.completed = true;
        done.next_run_at = None;
        assert_eq!(
            schedule_chip_label(&done, None, now(), &ja()),
            "1 回だけ · 完了"
        );
    }

    #[test]
    fn the_inbox_line_names_the_run_a_card_shows() {
        assert_eq!(
            automation_inbox_line(&automation(), Some(&run()), now(), &ja()).as_deref(),
            Some("自動実行 · 平日 9:00 · 今日 9:00 の回")
        );
        assert_eq!(
            automation_inbox_line(
                &automation(),
                Some(&run()),
                now(),
                &FormatContext::new(Locale::En, "Asia/Tokyo")
            )
            .as_deref(),
            Some("Automation · Weekdays 9:00 · Today 9:00 run")
        );
        let mut skipped = automation();
        skipped.last_run.as_mut().unwrap().outcome = AutomationOutcome::SkippedPrecheck;
        let mut yesterday = run();
        yesterday.scheduled_for = at("2026-11-28T00:00:00Z");
        assert_eq!(
            automation_inbox_line(&skipped, Some(&yesterday), now(), &ja()).as_deref(),
            Some("自動実行 · 平日 9:00 · 昨日 9:00 の回")
        );
        assert_eq!(
            automation_inbox_line(&automation(), None, now(), &ja()),
            None
        );
    }
}
