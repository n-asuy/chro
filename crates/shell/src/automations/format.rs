//! Labels for schedules, run times and results.
//!
//! Every time is read in the automation's own time zone, so "平日 9:00" and
//! "次回 月 9:00" agree even when the machine's zone differs, and the same
//! instant reads the same in the list, the tree, the header chip and the inbox.

use backend_protocol::{AutomationNotify, AutomationOutcome, AutomationRun, AutomationSchedule};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use ui_core::i18n::{Locale, TranslationKey as T};

/// The language and time zone labels are written in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FormatContext {
    pub(crate) locale: Locale,
    pub(crate) timezone: String,
    /// The zone's human name in `locale`, when the host knows one.
    zone_name: Option<String>,
    tz: Tz,
}

impl FormatContext {
    /// An unknown zone name reads as UTC; the server rejects such zones, so
    /// only a newer server's zone database can produce one.
    pub(crate) fn new(locale: Locale, timezone: &str) -> Self {
        Self {
            locale,
            timezone: timezone.to_owned(),
            zone_name: None,
            tz: parse_timezone(timezone).unwrap_or(Tz::UTC),
        }
    }

    /// The context naming its zone `zone_name` ("日本標準時", "Japan
    /// Standard Time").
    pub(crate) fn with_zone_name(mut self, zone_name: Option<String>) -> Self {
        self.zone_name = zone_name;
        self
    }

    /// The zone's human name, else its id.
    pub(crate) fn zone_label(&self) -> String {
        self.zone_name
            .clone()
            .unwrap_or_else(|| self.timezone.clone())
    }

    pub(crate) fn t(&self, key: T) -> String {
        self.locale.original_text(key).to_owned()
    }

    pub(crate) fn t_with(&self, key: T, replacements: &[(&str, &str)]) -> String {
        translate(self.locale, key, replacements)
    }

    pub(crate) fn parts(&self, instant: DateTime<Utc>) -> ZonedParts {
        zoned_parts(instant, self.tz)
    }
}

pub(crate) fn translate(locale: Locale, key: T, replacements: &[(&str, &str)]) -> String {
    replacements.iter().fold(
        locale.original_text(key).to_owned(),
        |text, (name, value)| text.replace(&format!("{{{name}}}"), value),
    )
}

pub(crate) fn parse_timezone(name: &str) -> Option<Tz> {
    name.parse().ok()
}

/// Wall-clock fields of an instant in a time zone. `weekday` is 0 (Sunday)
/// to 6 (Saturday).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ZonedParts {
    pub(crate) year: i32,
    pub(crate) month: u32,
    pub(crate) day: u32,
    pub(crate) hour: u32,
    pub(crate) minute: u32,
    pub(crate) weekday: u8,
}

pub(crate) fn zoned_parts(instant: DateTime<Utc>, tz: Tz) -> ZonedParts {
    let local = instant.with_timezone(&tz);
    ZonedParts {
        year: local.year(),
        month: local.month(),
        day: local.day(),
        hour: local.hour(),
        minute: local.minute(),
        weekday: local.weekday().num_days_from_sunday() as u8,
    }
}

impl ZonedParts {
    fn date(self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, self.day).unwrap_or_default()
    }

    fn clock(self) -> String {
        format!("{}:{:02}", self.hour, self.minute)
    }

    fn month_day(self) -> String {
        format!("{}/{}", self.month, self.day)
    }
}

/// Calendar days from `from` to `to`, both read in the context's zone.
pub(crate) fn calendar_days_between(
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    context: &FormatContext,
) -> i64 {
    (context.parts(to).date() - context.parts(from).date()).num_days()
}

/// The instant at which `tz`'s wall clock reads `date` `hour:minute`. A wall
/// time skipped by a DST change resolves to the instant after the gap; one
/// that occurs twice resolves to the earlier.
pub(crate) fn zoned_wall_time_to_utc(
    date: NaiveDate,
    hour: u32,
    minute: u32,
    tz: Tz,
) -> Option<DateTime<Utc>> {
    let wall = date.and_hms_opt(hour, minute, 0)?;
    tz.from_local_datetime(&wall)
        .earliest()
        .or_else(|| {
            // In a gap: the same wall time an hour later exists.
            tz.from_local_datetime(&(wall + chrono::Duration::hours(1)))
                .earliest()
        })
        .map(|local| local.with_timezone(&Utc))
}

/// "09:00" → "9:00".
pub(crate) fn format_time_of_day(time: &str) -> String {
    let (hours, minutes) = time.split_once(':').unwrap_or((time, "00"));
    format!("{}:{minutes}", hours.parse::<u32>().unwrap_or(0))
}

/// Short weekday name: 月 / Mon.
pub(crate) fn weekday_name(weekday: u8, locale: Locale) -> &'static str {
    const EN: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const JA: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
    let index = usize::from(weekday % 7);
    match locale {
        Locale::En => EN[index],
        Locale::Ja => JA[index],
    }
}

pub(crate) fn schedule_kind_label(kind: &str, locale: Locale) -> &'static str {
    locale.original_text(match kind {
        "interval" => T::AutomationRepeatInterval,
        "daily" => T::AutomationRepeatDaily,
        "weekdays" => T::AutomationRepeatWeekdays,
        "weekly" => T::AutomationRepeatWeekly,
        "once" => T::AutomationRepeatOnce,
        _ => T::AutomationRepeatCustom,
    })
}

fn interval_label(minutes: u32, context: &FormatContext) -> String {
    if minutes >= 60 && minutes.is_multiple_of(60) {
        let count = (minutes / 60).to_string();
        context.t_with(T::AutomationEveryHours, &[("count", &count)])
    } else {
        let count = minutes.to_string();
        context.t_with(T::AutomationEveryMinutes, &[("count", &count)])
    }
}

/// The schedule in a few words: "平日 9:00", "30 分ごと", "1 回だけ".
pub(crate) fn schedule_label(schedule: &AutomationSchedule, context: &FormatContext) -> String {
    match schedule {
        AutomationSchedule::Interval { minutes } => interval_label(*minutes, context),
        AutomationSchedule::Daily { time } => context.t_with(
            T::AutomationScheduleDaily,
            &[("time", &format_time_of_day(time))],
        ),
        AutomationSchedule::Weekdays { time } => context.t_with(
            T::AutomationScheduleWeekdays,
            &[("time", &format_time_of_day(time))],
        ),
        AutomationSchedule::Weekly { weekday, time } => context.t_with(
            T::AutomationScheduleWeekly,
            &[
                ("weekday", weekday_name(*weekday, context.locale)),
                ("time", &format_time_of_day(time)),
            ],
        ),
        AutomationSchedule::Once { .. } => context.t(T::AutomationRepeatOnce),
        AutomationSchedule::Custom { .. } | AutomationSchedule::Other(_) => {
            context.t(T::AutomationRepeatCustom)
        }
    }
}

/// The schedule with everything the short label leaves out, for the header
/// popover: "平日 9:00（日本標準時）", "1 回だけ 12/1（月）9:00", the RRULE.
pub(crate) fn schedule_detail_label(
    schedule: &AutomationSchedule,
    context: &FormatContext,
) -> String {
    let zone = || context.zone_label();
    match schedule {
        AutomationSchedule::Interval { .. } => schedule_label(schedule, context),
        AutomationSchedule::Once { at } => context.t_with(
            T::AutomationScheduleOnceAt,
            &[("time", &full_run_time(*at, context))],
        ),
        AutomationSchedule::Custom { rrule } => context.t_with(
            T::AutomationScheduleWithZone,
            &[("schedule", rrule), ("zone", &zone())],
        ),
        _ => context.t_with(
            T::AutomationScheduleWithZone,
            &[
                ("schedule", &schedule_label(schedule, context)),
                ("zone", &zone()),
            ],
        ),
    }
}

/// When the next (or a past) run is, relative to now: "今日 9:00",
/// "明日 2:00", "月 9:00" within the week, "12/8 9:00" beyond it.
pub(crate) fn relative_run_time(
    instant: DateTime<Utc>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    let parts = context.parts(instant);
    let time = parts.clock();
    match calendar_days_between(now, instant, context) {
        0 => context.t_with(T::AutomationToday, &[("time", &time)]),
        1 => context.t_with(T::AutomationTomorrow, &[("time", &time)]),
        -1 => context.t_with(T::AutomationYesterday, &[("time", &time)]),
        days if days > 1 && days < 7 => {
            format!("{} {time}", weekday_name(parts.weekday, context.locale))
        }
        _ => format!("{} {time}", parts.month_day()),
    }
}

/// The next run as the session tree's trailing column shows it: "2:00"
/// within a day, "明日 9:00", "月 9:00" within the week, "12/8" beyond it.
/// Days are named as [`relative_run_time`] names them, so a row and its
/// header never call one run by different days.
pub(crate) fn compact_run_time(
    instant: DateTime<Utc>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    let parts = context.parts(instant);
    let ahead = instant - now;
    if ahead >= chrono::Duration::zero() && ahead < chrono::Duration::days(1) {
        return parts.clock();
    }
    let days = calendar_days_between(now, instant, context);
    if (0..7).contains(&days) {
        relative_run_time(instant, now, context)
    } else {
        parts.month_day()
    }
}

/// A run time with its date: "12/1（月）9:00" / "Mon 12/1 9:00".
pub(crate) fn full_run_time(instant: DateTime<Utc>, context: &FormatContext) -> String {
    let parts = context.parts(instant);
    context.t_with(
        T::AutomationFullDate,
        &[
            ("date", &parts.month_day()),
            ("weekday", weekday_name(parts.weekday, context.locale)),
            ("time", &parts.clock()),
        ],
    )
}

/// A run's start this far past its time is worth naming.
const LATE_AFTER_MINUTES: i64 = 2;

/// A run by day and time: "今日 9:00", "昨日 9:00", "11/24（月）9:00".
fn named_run_time(instant: DateTime<Utc>, now: DateTime<Utc>, context: &FormatContext) -> String {
    match calendar_days_between(now, instant, context) {
        0 | -1 => relative_run_time(instant, now, context),
        _ => full_run_time(instant, context),
    }
}

/// The line above a run in the conversation: "11/24（月）9:00",
/// "今日 9:00 · 9:42 に実行", "昨日 9:00 · 失敗".
pub(crate) fn run_divider_label(
    run: &AutomationRun,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    let mut parts = vec![named_run_time(run.scheduled_for, now, context)];
    if run.trigger == backend_protocol::AutomationTrigger::Manual {
        parts.push(context.t(T::AutomationRunManual));
    } else if let Some(started) = run.started_at {
        if started - run.scheduled_for >= chrono::Duration::minutes(LATE_AFTER_MINUTES) {
            let time = if calendar_days_between(run.scheduled_for, started, context) == 0 {
                context.parts(started).clock()
            } else {
                named_run_time(started, now, context)
            };
            parts.push(context.t_with(T::AutomationRunLate, &[("time", &time)]));
        }
    }
    if matches!(
        run.outcome,
        AutomationOutcome::Failed | AutomationOutcome::Running
    ) {
        parts.push(outcome_label(&run.outcome, context.locale).to_owned());
    }
    parts.join(" · ")
}

/// The time a row of folded runs covers: "昨日 9:00",
/// "11/25（火） 〜 11/28（金）".
pub(crate) fn run_range_label(
    runs: &[&AutomationRun],
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        return String::new();
    };
    if runs.len() < 2 {
        return named_run_time(first.scheduled_for, now, context);
    }
    let day = |instant: DateTime<Utc>| {
        let parts = context.parts(instant);
        context.t_with(
            T::AutomationFullDay,
            &[
                ("date", &parts.month_day()),
                ("weekday", weekday_name(parts.weekday, context.locale)),
            ],
        )
    };
    let (from, to) = (day(first.scheduled_for), day(last.scheduled_for));
    if from != to {
        return context.t_with(T::AutomationRunRange, &[("from", &from), ("to", &to)]);
    }
    context.t_with(
        T::AutomationRunRange,
        &[
            ("from", &named_run_time(first.scheduled_for, now, context)),
            ("to", &context.parts(last.scheduled_for).clock()),
        ],
    )
}

/// What folded runs came to: "報告なし 2 回 · 実行前チェックでスキップ 1 回".
pub(crate) fn quiet_runs_label(runs: &[&AutomationRun], locale: Locale) -> String {
    [
        (AutomationOutcome::NoReport, T::AutomationQuietNoReport),
        (
            AutomationOutcome::SkippedPrecheck,
            T::AutomationQuietPrecheck,
        ),
        (AutomationOutcome::SkippedMissed, T::AutomationQuietMissed),
        (AutomationOutcome::SkippedOverlap, T::AutomationQuietOverlap),
    ]
    .into_iter()
    .filter_map(|(outcome, key)| {
        let count = runs.iter().filter(|run| run.outcome == outcome).count();
        (count > 0).then(|| translate(locale, key, &[("count", &count.to_string())]))
    })
    .collect::<Vec<_>>()
    .join(" · ")
}

/// The day of a past run: "今日", "昨日", "11/17".
pub(crate) fn run_day_label(
    instant: DateTime<Utc>,
    now: DateTime<Utc>,
    context: &FormatContext,
) -> String {
    match calendar_days_between(now, instant, context) {
        0 => context.t(T::AutomationDayToday),
        -1 => context.t(T::AutomationDayYesterday),
        _ => context.parts(instant).month_day(),
    }
}

/// How a result reads at a glance: the colour of its dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutcomeTone {
    Reported,
    Quiet,
    Failed,
    Running,
    /// Waiting on the owner (a sender to approve).
    Attention,
}

pub(crate) fn outcome_tone(outcome: &AutomationOutcome) -> OutcomeTone {
    match outcome {
        AutomationOutcome::Reported => OutcomeTone::Reported,
        AutomationOutcome::Failed => OutcomeTone::Failed,
        AutomationOutcome::Running => OutcomeTone::Running,
        AutomationOutcome::NoReport
        | AutomationOutcome::SkippedPrecheck
        | AutomationOutcome::SkippedMissed
        | AutomationOutcome::SkippedOverlap
        | AutomationOutcome::Other(_) => OutcomeTone::Quiet,
    }
}

pub(crate) fn outcome_label(outcome: &AutomationOutcome, locale: Locale) -> &'static str {
    locale.original_text(match outcome {
        AutomationOutcome::Running => T::AutomationOutcomeRunning,
        AutomationOutcome::Reported => T::AutomationOutcomeReported,
        AutomationOutcome::NoReport => T::AutomationOutcomeNoReport,
        AutomationOutcome::Failed => T::AutomationOutcomeFailed,
        AutomationOutcome::SkippedPrecheck
        | AutomationOutcome::SkippedMissed
        | AutomationOutcome::SkippedOverlap
        | AutomationOutcome::Other(_) => T::AutomationOutcomeSkipped,
    })
}

/// An unknown condition from a newer server reads as its wire value.
pub(crate) fn notify_label(notify: &AutomationNotify, locale: Locale) -> String {
    let key = match notify {
        AutomationNotify::Reported => T::AutomationNotifyReported,
        AutomationNotify::Always => T::AutomationNotifyAlways,
        AutomationNotify::Failed => T::AutomationNotifyFailed,
        AutomationNotify::Never => T::AutomationNotifyNever,
        AutomationNotify::Other(value) => return value.clone(),
    };
    locale.original_text(key).to_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use backend_protocol::AutomationTrigger;

    use super::*;

    pub(crate) fn at(iso: &str) -> DateTime<Utc> {
        iso.parse().unwrap()
    }

    pub(crate) fn run_at(scheduled_for: &str) -> AutomationRun {
        AutomationRun {
            id: "00000000-0000-0000-0000-0000000000c1".parse().unwrap(),
            automation_id: "00000000-0000-0000-0000-0000000000a1".parse().unwrap(),
            scheduled_for: at(scheduled_for),
            started_at: Some(at(scheduled_for)),
            finished_at: None,
            trigger: AutomationTrigger::Schedule,
            outcome: AutomationOutcome::Reported,
            session_id: None,
            task_run_id: None,
            detail: None,
            read_at: None,
            created_at: None,
        }
    }

    /// Sunday 2026-11-29 10:00 in Tokyo.
    fn now() -> DateTime<Utc> {
        at("2026-11-29T01:00:00Z")
    }

    fn ja() -> FormatContext {
        FormatContext::new(Locale::Ja, "Asia/Tokyo")
    }

    fn en() -> FormatContext {
        FormatContext::new(Locale::En, "Asia/Tokyo")
    }

    fn time(time: &str) -> String {
        time.to_owned()
    }

    #[test]
    fn zoned_parts_read_the_wall_clock_of_the_zone() {
        assert_eq!(
            ja().parts(now()),
            ZonedParts {
                year: 2026,
                month: 11,
                day: 29,
                hour: 10,
                minute: 0,
                weekday: 0
            }
        );
        let new_york = FormatContext::new(Locale::Ja, "America/New_York").parts(now());
        assert_eq!((new_york.day, new_york.hour, new_york.weekday), (28, 20, 6));
    }

    #[test]
    fn schedule_labels_name_every_preset_in_japanese() {
        let label = |schedule| schedule_label(&schedule, &ja());
        assert_eq!(
            label(AutomationSchedule::Weekdays {
                time: time("09:00")
            }),
            "平日 9:00"
        );
        assert_eq!(
            label(AutomationSchedule::Daily {
                time: time("02:00")
            }),
            "毎日 2:00"
        );
        assert_eq!(
            label(AutomationSchedule::Weekly {
                weekday: 1,
                time: time("10:00")
            }),
            "毎週月曜 10:00"
        );
        assert_eq!(
            label(AutomationSchedule::Interval { minutes: 30 }),
            "30 分ごと"
        );
        assert_eq!(
            label(AutomationSchedule::Interval { minutes: 120 }),
            "2 時間ごと"
        );
        assert_eq!(
            label(AutomationSchedule::Once {
                at: at("2026-11-27T09:00:00Z")
            }),
            "1 回だけ"
        );
        assert_eq!(
            label(AutomationSchedule::Custom {
                rrule: "FREQ=HOURLY".into()
            }),
            "カスタム"
        );
    }

    #[test]
    fn schedule_labels_name_presets_in_english() {
        let label = |schedule| schedule_label(&schedule, &en());
        assert_eq!(
            label(AutomationSchedule::Weekdays {
                time: time("09:00")
            }),
            "Weekdays 9:00"
        );
        assert_eq!(
            label(AutomationSchedule::Weekly {
                weekday: 0,
                time: time("18:30")
            }),
            "Every Sun 18:30"
        );
        assert_eq!(
            label(AutomationSchedule::Interval { minutes: 90 }),
            "Every 90 min"
        );
    }

    #[test]
    fn a_time_of_day_drops_only_the_leading_zero_of_the_hour() {
        assert_eq!(format_time_of_day("09:05"), "9:05");
        assert_eq!(format_time_of_day("00:00"), "0:00");
        assert_eq!(format_time_of_day("23:59"), "23:59");
    }

    #[test]
    fn the_detail_label_adds_the_zone_and_spells_out_one_offs_and_rules() {
        let named = ja().with_zone_name(Some("日本標準時".into()));
        assert_eq!(
            schedule_detail_label(
                &AutomationSchedule::Weekdays {
                    time: time("09:00")
                },
                &named
            ),
            "平日 9:00（日本標準時）"
        );
        assert_eq!(
            schedule_detail_label(
                &AutomationSchedule::Once {
                    at: at("2026-12-01T00:00:00Z")
                },
                &ja()
            ),
            "1 回だけ 12/1（火）9:00"
        );
        assert_eq!(
            schedule_detail_label(
                &AutomationSchedule::Custom {
                    rrule: "FREQ=HOURLY".into()
                },
                &en()
            ),
            "FREQ=HOURLY (Asia/Tokyo)",
            "a zone the host cannot name reads as its id"
        );
    }

    #[test]
    fn relative_times_name_today_tomorrow_and_yesterday() {
        assert_eq!(
            relative_run_time(at("2026-11-29T05:00:00Z"), now(), &ja()),
            "今日 14:00"
        );
        assert_eq!(
            relative_run_time(at("2026-11-30T00:00:00Z"), now(), &ja()),
            "明日 9:00"
        );
        assert_eq!(
            relative_run_time(at("2026-11-28T00:00:00Z"), now(), &en()),
            "Yesterday 9:00"
        );
    }

    #[test]
    fn relative_times_use_the_weekday_within_the_week_and_the_date_beyond() {
        assert_eq!(
            relative_run_time(at("2026-12-01T00:00:00Z"), now(), &ja()),
            "火 9:00"
        );
        assert_eq!(
            relative_run_time(at("2026-12-01T00:00:00Z"), now(), &en()),
            "Tue 9:00"
        );
        assert_eq!(
            relative_run_time(at("2026-12-08T00:00:00Z"), now(), &ja()),
            "12/8 9:00"
        );
        assert_eq!(
            relative_run_time(at("2026-11-17T01:00:00Z"), now(), &ja()),
            "11/17 10:00"
        );
    }

    #[test]
    fn days_are_read_in_the_automations_zone_not_the_machines() {
        let new_york = FormatContext::new(Locale::Ja, "America/New_York");
        assert_eq!(
            relative_run_time(at("2026-11-30T00:00:00Z"), now(), &new_york),
            "明日 19:00"
        );
    }

    #[test]
    fn compact_times_show_the_clock_within_a_day_and_the_date_beyond_the_week() {
        assert_eq!(
            compact_run_time(at("2026-11-29T17:00:00Z"), now(), &ja()),
            "2:00"
        );
        assert_eq!(
            compact_run_time(at("2026-11-30T03:00:00Z"), now(), &ja()),
            "明日 12:00"
        );
        assert_eq!(
            compact_run_time(at("2026-12-01T00:00:00Z"), now(), &ja()),
            "火 9:00"
        );
        assert_eq!(
            compact_run_time(at("2026-12-10T00:00:00Z"), now(), &ja()),
            "12/10"
        );
    }

    #[test]
    fn full_run_times_and_run_days_read_per_language() {
        assert_eq!(
            full_run_time(at("2026-12-01T00:00:00Z"), &ja()),
            "12/1（火）9:00"
        );
        assert_eq!(
            full_run_time(at("2026-12-01T00:00:00Z"), &en()),
            "Tue 12/1 9:00"
        );
        assert_eq!(
            run_day_label(at("2026-11-29T00:00:00Z"), now(), &ja()),
            "今日"
        );
        assert_eq!(
            run_day_label(at("2026-11-28T00:00:00Z"), now(), &en()),
            "yesterday"
        );
        assert_eq!(
            run_day_label(at("2026-11-17T00:00:00Z"), now(), &ja()),
            "11/17"
        );
    }

    #[test]
    fn skipped_and_empty_runs_are_quiet() {
        assert_eq!(
            outcome_tone(&AutomationOutcome::Reported),
            OutcomeTone::Reported
        );
        assert_eq!(
            outcome_tone(&AutomationOutcome::Failed),
            OutcomeTone::Failed
        );
        assert_eq!(
            outcome_tone(&AutomationOutcome::Running),
            OutcomeTone::Running
        );
        for outcome in [
            AutomationOutcome::NoReport,
            AutomationOutcome::SkippedPrecheck,
            AutomationOutcome::SkippedMissed,
            AutomationOutcome::SkippedOverlap,
        ] {
            assert_eq!(outcome_tone(&outcome), OutcomeTone::Quiet);
        }
        assert_eq!(
            outcome_label(&AutomationOutcome::Reported, Locale::Ja),
            "報告あり"
        );
        assert_eq!(
            outcome_label(&AutomationOutcome::NoReport, Locale::Ja),
            "報告なし"
        );
        assert_eq!(
            outcome_label(&AutomationOutcome::SkippedOverlap, Locale::Ja),
            "スキップ"
        );
        assert_eq!(
            outcome_label(&AutomationOutcome::Failed, Locale::Ja),
            "失敗"
        );
    }

    /// Sunday 12:00 in Tokyo.
    fn noon() -> DateTime<Utc> {
        at("2026-11-29T03:00:00Z")
    }

    #[test]
    fn a_divider_names_a_run_by_its_day_and_by_its_date_beyond_yesterday() {
        assert_eq!(
            run_divider_label(&run_at("2026-11-29T00:00:00Z"), noon(), &ja()),
            "今日 9:00"
        );
        assert_eq!(
            run_divider_label(&run_at("2026-11-24T00:00:00Z"), noon(), &ja()),
            "11/24（火）9:00"
        );
    }

    #[test]
    fn a_divider_says_when_a_run_started_late_was_asked_for_or_failed() {
        let mut late = run_at("2026-11-29T00:00:00Z");
        late.started_at = Some(at("2026-11-29T00:42:10Z"));
        assert_eq!(
            run_divider_label(&late, noon(), &ja()),
            "今日 9:00 · 9:42 に実行"
        );

        let mut overnight = run_at("2026-11-28T14:30:00Z");
        overnight.started_at = Some(at("2026-11-28T22:00:00Z"));
        assert_eq!(
            run_divider_label(&overnight, noon(), &ja()),
            "昨日 23:30 · 今日 7:00 に実行"
        );

        let mut manual = run_at("2026-11-29T00:00:00Z");
        manual.trigger = AutomationTrigger::Manual;
        assert_eq!(
            run_divider_label(&manual, noon(), &ja()),
            "今日 9:00 · 手動"
        );

        let mut failed = run_at("2026-11-28T00:00:00Z");
        failed.outcome = AutomationOutcome::Failed;
        assert_eq!(
            run_divider_label(&failed, noon(), &ja()),
            "昨日 9:00 · 失敗"
        );
    }

    #[test]
    fn a_range_names_the_span_of_folded_runs() {
        let first = run_at("2026-11-25T00:00:00Z");
        assert_eq!(run_range_label(&[&first], noon(), &ja()), "11/25（水）9:00");
        let later = run_at("2026-11-28T00:00:00Z");
        assert_eq!(
            run_range_label(&[&first, &later], noon(), &ja()),
            "11/25（水） 〜 11/28（土）"
        );
        let same_day = run_at("2026-11-25T03:00:00Z");
        assert_eq!(
            run_range_label(&[&first, &same_day], noon(), &ja()),
            "11/25（水）9:00 〜 12:00"
        );
    }

    #[test]
    fn folded_runs_are_counted_by_what_they_came_to() {
        let outcome = |outcome| AutomationRun {
            outcome,
            ..run_at("2026-11-29T00:00:00Z")
        };
        let runs = [
            outcome(AutomationOutcome::NoReport),
            outcome(AutomationOutcome::SkippedPrecheck),
            outcome(AutomationOutcome::NoReport),
        ];
        let refs: Vec<_> = runs.iter().collect();
        assert_eq!(
            quiet_runs_label(&refs, Locale::Ja),
            "報告なし 2 回 · 実行前チェックでスキップ 1 回"
        );
    }

    #[test]
    fn a_wall_time_resolves_across_daylight_saving_changes() {
        let tz: Tz = "America/New_York".parse().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        // 2:30 does not exist on the spring-forward day; it reads as 3:30 EDT.
        assert_eq!(
            zoned_wall_time_to_utc(date, 2, 30, tz),
            Some(at("2026-03-08T07:30:00Z"))
        );
        let tokyo: Tz = "Asia/Tokyo".parse().unwrap();
        assert_eq!(
            zoned_wall_time_to_utc(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), 9, 0, tokyo),
            Some(at("2026-12-01T00:00:00Z"))
        );
    }
}
