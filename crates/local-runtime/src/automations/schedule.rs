//! When an automation runs: the schedule people pick, the RFC 5545 rule it is
//! stored as, and the next occurrence after a moment.
//!
//! Only the part of RFC 5545 an automation needs is accepted: FREQ (MINUTELY,
//! HOURLY, DAILY, WEEKLY, MONTHLY), INTERVAL, BYDAY (weekdays without an
//! ordinal), BYHOUR, BYMINUTE, BYMONTHDAY, and COUNT=1 for a single run.
//! Anything else is refused rather than half-honoured. Wall-clock times are
//! read in the automation's IANA time zone, so a 9:00 run stays at 9:00 across
//! daylight-saving changes.

use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc,
    Weekday,
};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

/// The shortest interval an automation may repeat at.
pub const MIN_INTERVAL_MINUTES: u32 = 5;

/// The largest INTERVAL accepted, so looking for the next occurrence stays
/// cheap and no arithmetic on it can overflow.
const MAX_INTERVAL: u32 = 10_000;

/// A schedule as people choose it in the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    Interval {
        minutes: u32,
    },
    Daily {
        time: String,
    },
    Weekdays {
        time: String,
    },
    /// `weekday`: 0 = Sunday .. 6 = Saturday.
    Weekly {
        weekday: u8,
        time: String,
    },
    Once {
        at: DateTime<Utc>,
    },
    Custom {
        rrule: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error("invalid time '{0}'; use HH:MM")]
    Time(String),
    #[error("weekday must be 0 (Sunday) to 6 (Saturday)")]
    Weekday,
    #[error(
        "interval must be at least {MIN_INTERVAL_MINUTES} minutes and at most {MAX_INTERVAL} units"
    )]
    Interval,
    #[error("unknown time zone '{0}'")]
    TimeZone(String),
    #[error("unsupported recurrence rule: {0}")]
    Rule(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

/// A parsed, validated recurrence rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    freq: Freq,
    interval: u32,
    by_day: Vec<Weekday>,
    by_hour: Vec<u32>,
    by_minute: Vec<u32>,
    by_month_day: Vec<u32>,
    once: bool,
}

const WEEKDAY_CODES: [(Weekday, &str); 7] = [
    (Weekday::Mon, "MO"),
    (Weekday::Tue, "TU"),
    (Weekday::Wed, "WE"),
    (Weekday::Thu, "TH"),
    (Weekday::Fri, "FR"),
    (Weekday::Sat, "SA"),
    (Weekday::Sun, "SU"),
];

fn weekday_code(day: Weekday) -> &'static str {
    WEEKDAY_CODES
        .iter()
        .find(|(d, _)| *d == day)
        .map(|(_, c)| *c)
        .unwrap()
}

fn numbers(value: &str, max: u32, what: &str) -> Result<Vec<u32>, ScheduleError> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let n: u32 = part
            .parse()
            .map_err(|_| ScheduleError::Rule(format!("{what}={value}")))?;
        if n > max {
            return Err(ScheduleError::Rule(format!("{what}={value}")));
        }
        out.push(n);
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

impl Rule {
    pub fn parse(text: &str) -> Result<Self, ScheduleError> {
        let body = text.trim();
        let body = body.strip_prefix("RRULE:").unwrap_or(body);
        let mut freq = None;
        let mut rule = Rule {
            freq: Freq::Daily,
            interval: 1,
            by_day: Vec::new(),
            by_hour: Vec::new(),
            by_minute: Vec::new(),
            by_month_day: Vec::new(),
            once: false,
        };
        for part in body.split(';').filter(|p| !p.is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| ScheduleError::Rule(part.to_string()))?;
            let value = value.trim();
            match key.trim().to_ascii_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match value.to_ascii_uppercase().as_str() {
                        "MINUTELY" => Freq::Minutely,
                        "HOURLY" => Freq::Hourly,
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        other => return Err(ScheduleError::Rule(format!("FREQ={other}"))),
                    })
                }
                "INTERVAL" => {
                    rule.interval = value
                        .parse()
                        .ok()
                        .filter(|n| (1..=MAX_INTERVAL).contains(n))
                        .ok_or_else(|| ScheduleError::Rule(format!("INTERVAL={value}")))?
                }
                "BYDAY" => {
                    for code in value.split(',') {
                        let code = code.trim().to_ascii_uppercase();
                        let day = WEEKDAY_CODES
                            .iter()
                            .find(|(_, c)| *c == code)
                            .map(|(d, _)| *d)
                            .ok_or_else(|| ScheduleError::Rule(format!("BYDAY={value}")))?;
                        if !rule.by_day.contains(&day) {
                            rule.by_day.push(day);
                        }
                    }
                    rule.by_day.sort_by_key(|d| d.num_days_from_monday());
                }
                "BYHOUR" => rule.by_hour = numbers(value, 23, "BYHOUR")?,
                "BYMINUTE" => rule.by_minute = numbers(value, 59, "BYMINUTE")?,
                "BYMONTHDAY" => {
                    rule.by_month_day = numbers(value, 31, "BYMONTHDAY")?;
                    if rule.by_month_day.contains(&0) {
                        return Err(ScheduleError::Rule(format!("BYMONTHDAY={value}")));
                    }
                }
                "COUNT" if value == "1" => rule.once = true,
                other => return Err(ScheduleError::Rule(format!("{other}={value}"))),
            }
        }
        rule.freq = freq.ok_or_else(|| ScheduleError::Rule("FREQ is required".into()))?;
        let sub_daily = matches!(rule.freq, Freq::Minutely | Freq::Hourly);
        if sub_daily
            && (!rule.by_day.is_empty()
                || !rule.by_hour.is_empty()
                || !rule.by_minute.is_empty()
                || !rule.by_month_day.is_empty())
        {
            return Err(ScheduleError::Rule(
                "MINUTELY and HOURLY take only INTERVAL".into(),
            ));
        }
        if sub_daily && !rule.once && rule.step_minutes() < MIN_INTERVAL_MINUTES as i64 {
            return Err(ScheduleError::Interval);
        }
        if rule.freq == Freq::Monthly && !rule.by_day.is_empty() {
            return Err(ScheduleError::Rule(
                "MONTHLY takes BYMONTHDAY, not BYDAY".into(),
            ));
        }
        if rule.freq != Freq::Monthly && !rule.by_month_day.is_empty() {
            return Err(ScheduleError::Rule("BYMONTHDAY needs FREQ=MONTHLY".into()));
        }
        Ok(rule)
    }

    /// The rule in RFC 5545 text, without the `RRULE:` prefix.
    pub fn to_text(&self) -> String {
        let freq = match self.freq {
            Freq::Minutely => "MINUTELY",
            Freq::Hourly => "HOURLY",
            Freq::Daily => "DAILY",
            Freq::Weekly => "WEEKLY",
            Freq::Monthly => "MONTHLY",
        };
        let mut parts = vec![format!("FREQ={freq}")];
        if self.interval != 1 {
            parts.push(format!("INTERVAL={}", self.interval));
        }
        if !self.by_day.is_empty() {
            let days: Vec<_> = self.by_day.iter().map(|d| weekday_code(*d)).collect();
            parts.push(format!("BYDAY={}", days.join(",")));
        }
        let join = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        if !self.by_month_day.is_empty() {
            parts.push(format!("BYMONTHDAY={}", join(&self.by_month_day)));
        }
        if !self.by_hour.is_empty() {
            parts.push(format!("BYHOUR={}", join(&self.by_hour)));
        }
        if !self.by_minute.is_empty() {
            parts.push(format!("BYMINUTE={}", join(&self.by_minute)));
        }
        if self.once {
            parts.push("COUNT=1".into());
        }
        parts.join(";")
    }

    pub fn is_once(&self) -> bool {
        self.once
    }

    fn step_minutes(&self) -> i64 {
        let unit = if self.freq == Freq::Hourly { 60 } else { 1 };
        self.interval as i64 * unit
    }

    /// The first occurrence strictly after `after`, or `None` when there is
    /// none (a single run that already happened).
    pub fn next_after(
        &self,
        dtstart: DateTime<Utc>,
        tz: Tz,
        after: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        if self.once {
            return (dtstart > after).then_some(dtstart);
        }
        if matches!(self.freq, Freq::Minutely | Freq::Hourly) {
            if after < dtstart {
                return Some(dtstart);
            }
            let step = self.step_minutes() * 60;
            let elapsed = (after - dtstart).num_seconds();
            let k = elapsed / step + 1;
            return Some(dtstart + Duration::seconds(k * step));
        }

        let start_local = dtstart.with_timezone(&tz);
        let hours = if self.by_hour.is_empty() {
            vec![start_local.hour_of_day()]
        } else {
            self.by_hour.clone()
        };
        let minutes = if self.by_minute.is_empty() {
            vec![start_local.minute_of_hour()]
        } else {
            self.by_minute.clone()
        };
        let mut times: Vec<NaiveTime> = hours
            .iter()
            .flat_map(|h| minutes.iter().map(move |m| (*h, *m)))
            .filter_map(|(h, m)| NaiveTime::from_hms_opt(h, m, 0))
            .collect();
        times.sort_unstable();

        let start_date = start_local.date_naive();
        let mut day = after.with_timezone(&tz).date_naive().max(start_date);
        // Long enough to find a monthly rule on the 31st with any interval up
        // to a year; rules that never match within it have no occurrence.
        let horizon = 400 * self.interval.max(1) as i64;
        for _ in 0..=horizon {
            if self.day_matches(day, start_date) {
                for time in &times {
                    if let Some(at) = resolve_local(tz, day.and_time(*time)) {
                        if at > after && at >= dtstart {
                            return Some(at);
                        }
                    }
                }
            }
            day = day.succ_opt()?;
        }
        None
    }

    fn day_matches(&self, day: NaiveDate, start: NaiveDate) -> bool {
        match self.freq {
            Freq::Daily => {
                let offset = (day - start).num_days();
                offset % self.interval as i64 == 0
                    && (self.by_day.is_empty() || self.by_day.contains(&day.weekday()))
            }
            Freq::Weekly => {
                let days = if self.by_day.is_empty() {
                    vec![start.weekday()]
                } else {
                    self.by_day.clone()
                };
                let week =
                    |d: NaiveDate| d - Duration::days(d.weekday().num_days_from_monday() as i64);
                let weeks = (week(day) - week(start)).num_days() / 7;
                weeks % self.interval as i64 == 0 && days.contains(&day.weekday())
            }
            Freq::Monthly => {
                let month_days = if self.by_month_day.is_empty() {
                    vec![start.day()]
                } else {
                    self.by_month_day.clone()
                };
                let months = (day.year() - start.year()) as i64 * 12 + day.month() as i64
                    - start.month() as i64;
                months % self.interval as i64 == 0 && month_days.contains(&day.day())
            }
            Freq::Minutely | Freq::Hourly => true,
        }
    }
}

trait WallClock {
    fn hour_of_day(&self) -> u32;
    fn minute_of_hour(&self) -> u32;
}

impl WallClock for DateTime<Tz> {
    fn hour_of_day(&self) -> u32 {
        chrono::Timelike::hour(self)
    }
    fn minute_of_hour(&self) -> u32 {
        chrono::Timelike::minute(self)
    }
}

/// A wall-clock time in `tz` as an instant. In a daylight-saving gap the
/// time does not exist and the run moves to the first minute after the gap;
/// when the clock goes back the earlier of the two instants is used.
fn resolve_local(tz: Tz, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&local) {
        LocalResult::Single(at) => Some(at.with_timezone(&Utc)),
        LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc)),
        LocalResult::None => {
            (1..=180).find_map(
                |m| match tz.from_local_datetime(&(local + Duration::minutes(m))) {
                    LocalResult::Single(at) => Some(at.with_timezone(&Utc)),
                    LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc)),
                    LocalResult::None => None,
                },
            )
        }
    }
}

pub fn parse_timezone(name: &str) -> Result<Tz, ScheduleError> {
    name.parse::<Tz>()
        .map_err(|_| ScheduleError::TimeZone(name.to_string()))
}

fn parse_time(text: &str) -> Result<(u32, u32), ScheduleError> {
    let (h, m) = text
        .split_once(':')
        .ok_or_else(|| ScheduleError::Time(text.to_string()))?;
    let h: u32 = h
        .parse()
        .map_err(|_| ScheduleError::Time(text.to_string()))?;
    let m: u32 = m
        .parse()
        .map_err(|_| ScheduleError::Time(text.to_string()))?;
    if h > 23 || m > 59 {
        return Err(ScheduleError::Time(text.to_string()));
    }
    Ok((h, m))
}

fn weekday_from_number(n: u8) -> Result<Weekday, ScheduleError> {
    Ok(match n {
        0 => Weekday::Sun,
        1 => Weekday::Mon,
        2 => Weekday::Tue,
        3 => Weekday::Wed,
        4 => Weekday::Thu,
        5 => Weekday::Fri,
        6 => Weekday::Sat,
        _ => return Err(ScheduleError::Weekday),
    })
}

fn weekday_number(day: Weekday) -> u8 {
    day.num_days_from_sunday() as u8
}

const WEEKDAYS: [Weekday; 5] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
];

impl Schedule {
    /// The stored rule and its DTSTART. `now` anchors intervals and is the
    /// earliest occurrence of the others.
    pub fn to_rule(&self, now: DateTime<Utc>) -> Result<(Rule, DateTime<Utc>), ScheduleError> {
        let at_time = |time: &str, freq: Freq, by_day: Vec<Weekday>| {
            let (h, m) = parse_time(time)?;
            Ok::<_, ScheduleError>(Rule {
                freq,
                interval: 1,
                by_day,
                by_hour: vec![h],
                by_minute: vec![m],
                by_month_day: Vec::new(),
                once: false,
            })
        };
        let rule = match self {
            Schedule::Interval { minutes } => {
                if *minutes < MIN_INTERVAL_MINUTES {
                    return Err(ScheduleError::Interval);
                }
                let (freq, interval) = if minutes % 60 == 0 {
                    (Freq::Hourly, minutes / 60)
                } else {
                    (Freq::Minutely, *minutes)
                };
                if interval > MAX_INTERVAL {
                    return Err(ScheduleError::Interval);
                }
                Rule {
                    freq,
                    interval,
                    by_day: Vec::new(),
                    by_hour: Vec::new(),
                    by_minute: Vec::new(),
                    by_month_day: Vec::new(),
                    once: false,
                }
            }
            Schedule::Daily { time } => at_time(time, Freq::Daily, Vec::new())?,
            Schedule::Weekdays { time } => at_time(time, Freq::Weekly, WEEKDAYS.to_vec())?,
            Schedule::Weekly { weekday, time } => {
                at_time(time, Freq::Weekly, vec![weekday_from_number(*weekday)?])?
            }
            Schedule::Once { at } => {
                return Ok((
                    Rule {
                        freq: Freq::Daily,
                        interval: 1,
                        by_day: Vec::new(),
                        by_hour: Vec::new(),
                        by_minute: Vec::new(),
                        by_month_day: Vec::new(),
                        once: true,
                    },
                    *at,
                ));
            }
            Schedule::Custom { rrule } => Rule::parse(rrule)?,
        };
        Ok((rule, now))
    }

    /// The schedule a stored rule reads as: the preset it was saved from, or
    /// `Custom`.
    pub fn from_rule(rule: &Rule, dtstart: DateTime<Utc>) -> Schedule {
        let time = || {
            (rule.by_hour.len() == 1 && rule.by_minute.len() == 1)
                .then(|| format!("{:02}:{:02}", rule.by_hour[0], rule.by_minute[0]))
        };
        let plain = rule.interval == 1 && rule.by_month_day.is_empty();
        if rule.once {
            return Schedule::Once { at: dtstart };
        }
        match rule.freq {
            Freq::Minutely => Schedule::Interval {
                minutes: rule.interval,
            },
            Freq::Hourly => Schedule::Interval {
                minutes: rule.interval * 60,
            },
            Freq::Daily if plain && rule.by_day.is_empty() => match time() {
                Some(time) => Schedule::Daily { time },
                None => Schedule::Custom {
                    rrule: rule.to_text(),
                },
            },
            Freq::Weekly if plain && rule.by_day == WEEKDAYS => match time() {
                Some(time) => Schedule::Weekdays { time },
                None => Schedule::Custom {
                    rrule: rule.to_text(),
                },
            },
            Freq::Weekly if plain && rule.by_day.len() == 1 => match time() {
                Some(time) => Schedule::Weekly {
                    weekday: weekday_number(rule.by_day[0]),
                    time,
                },
                None => Schedule::Custom {
                    rrule: rule.to_text(),
                },
            },
            _ => Schedule::Custom {
                rrule: rule.to_text(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn tokyo() -> Tz {
        parse_timezone("Asia/Tokyo").unwrap()
    }

    #[test]
    fn presets_round_trip_through_the_stored_rule() {
        let now = utc("2026-11-29T00:00:00Z");
        for schedule in [
            Schedule::Interval { minutes: 10 },
            Schedule::Interval { minutes: 120 },
            Schedule::Daily {
                time: "09:00".into(),
            },
            Schedule::Weekdays {
                time: "08:30".into(),
            },
            Schedule::Weekly {
                weekday: 1,
                time: "10:00".into(),
            },
            Schedule::Once {
                at: utc("2026-12-01T03:00:00Z"),
            },
            Schedule::Custom {
                rrule: "FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=9;BYMINUTE=0".into(),
            },
        ] {
            let (rule, dtstart) = schedule.to_rule(now).unwrap();
            let reparsed = Rule::parse(&rule.to_text()).unwrap();
            assert_eq!(
                Schedule::from_rule(&reparsed, dtstart),
                schedule,
                "{schedule:?}"
            );
        }
    }

    #[test]
    fn unsupported_rules_and_bad_input_are_refused() {
        for text in [
            "FREQ=YEARLY",
            "FREQ=DAILY;UNTIL=20270101T000000Z",
            "FREQ=DAILY;COUNT=3",
            "FREQ=MINUTELY;INTERVAL=1",
            "FREQ=HOURLY;BYMINUTE=5",
            "FREQ=MONTHLY;BYDAY=MO",
            "FREQ=WEEKLY;BYDAY=1MO",
            "BYHOUR=9",
        ] {
            assert!(Rule::parse(text).is_err(), "{text}");
        }
        let now = utc("2026-11-29T00:00:00Z");
        assert_eq!(
            Schedule::Daily {
                time: "25:00".into()
            }
            .to_rule(now),
            Err(ScheduleError::Time("25:00".into()))
        );
        assert_eq!(
            Schedule::Interval { minutes: 1 }.to_rule(now),
            Err(ScheduleError::Interval)
        );
        assert!(parse_timezone("Mars/Base").is_err());
    }

    #[test]
    fn a_schedule_that_is_accepted_can_always_be_read_back() {
        let now = utc("2026-11-29T00:00:00Z");
        for minutes in [
            MIN_INTERVAL_MINUTES,
            1439,
            1440,
            50_000,
            u32::MAX,
            u32::MAX / 60 * 60,
        ] {
            if let Ok((rule, dtstart)) = (Schedule::Interval { minutes }).to_rule(now) {
                let stored = Rule::parse(&rule.to_text()).unwrap();
                assert_eq!(
                    Schedule::from_rule(&stored, dtstart),
                    Schedule::Interval { minutes }
                );
                assert!(stored.next_after(dtstart, tokyo(), now).is_some());
            }
        }
        assert!(Schedule::Interval { minutes: u32::MAX }
            .to_rule(now)
            .is_err());
        assert!(Rule::parse("FREQ=DAILY;INTERVAL=4000000000").is_err());
    }

    #[test]
    fn daily_runs_at_the_wall_clock_time_in_the_zone() {
        let created = utc("2026-11-29T05:00:00Z"); // 14:00 in Tokyo
        let (rule, dtstart) = Schedule::Daily {
            time: "09:00".into(),
        }
        .to_rule(created)
        .unwrap();
        // Today's 9:00 has passed, so tomorrow 9:00 JST = 00:00 UTC.
        assert_eq!(
            rule.next_after(dtstart, tokyo(), created),
            Some(utc("2026-11-30T00:00:00Z"))
        );
    }

    #[test]
    fn weekdays_skip_the_weekend() {
        // Friday 2026-11-27 10:00 JST.
        let created = utc("2026-11-27T01:00:00Z");
        let (rule, dtstart) = Schedule::Weekdays {
            time: "09:00".into(),
        }
        .to_rule(created)
        .unwrap();
        // Next is Monday 2026-11-30 9:00 JST.
        assert_eq!(
            rule.next_after(dtstart, tokyo(), created),
            Some(utc("2026-11-30T00:00:00Z"))
        );
    }

    #[test]
    fn weekly_waits_for_its_weekday() {
        let created = utc("2026-11-29T00:00:00Z"); // Sunday 9:00 JST
        let (rule, dtstart) = Schedule::Weekly {
            weekday: 3,
            time: "18:00".into(),
        }
        .to_rule(created)
        .unwrap();
        assert_eq!(
            rule.next_after(dtstart, tokyo(), created),
            Some(utc("2026-12-02T09:00:00Z"))
        );
    }

    #[test]
    fn intervals_count_from_creation() {
        let created = utc("2026-11-29T00:00:00Z");
        let (rule, dtstart) = Schedule::Interval { minutes: 10 }.to_rule(created).unwrap();
        assert_eq!(
            rule.next_after(dtstart, tokyo(), utc("2026-11-29T00:25:00Z")),
            Some(utc("2026-11-29T00:30:00Z"))
        );
        assert_eq!(
            rule.next_after(dtstart, tokyo(), created),
            Some(utc("2026-11-29T00:10:00Z"))
        );
    }

    #[test]
    fn a_single_run_has_no_occurrence_after_it() {
        let at = utc("2026-12-01T03:00:00Z");
        let (rule, dtstart) = Schedule::Once { at }
            .to_rule(utc("2026-11-29T00:00:00Z"))
            .unwrap();
        assert_eq!(
            rule.next_after(dtstart, tokyo(), utc("2026-11-29T00:00:00Z")),
            Some(at)
        );
        assert_eq!(rule.next_after(dtstart, tokyo(), at), None);
    }

    #[test]
    fn monthly_on_the_31st_skips_short_months() {
        let created = utc("2026-11-29T00:00:00Z");
        let rule = Rule::parse("FREQ=MONTHLY;BYMONTHDAY=31;BYHOUR=9;BYMINUTE=0").unwrap();
        assert_eq!(
            rule.next_after(created, tokyo(), created),
            Some(utc("2026-12-31T00:00:00Z"))
        );
    }

    #[test]
    fn daylight_saving_keeps_the_wall_clock_and_moves_out_of_the_gap() {
        let ny = parse_timezone("America/New_York").unwrap();
        // 2027-03-14 02:30 does not exist in New York (clocks jump 2:00 -> 3:00).
        let created = utc("2027-03-13T12:00:00Z");
        let (rule, dtstart) = Schedule::Daily {
            time: "02:30".into(),
        }
        .to_rule(created)
        .unwrap();
        let first = rule.next_after(dtstart, ny, created).unwrap();
        assert_eq!(first, utc("2027-03-14T07:00:00Z")); // 03:00 EDT
        let (rule, dtstart) = Schedule::Daily {
            time: "09:00".into(),
        }
        .to_rule(created)
        .unwrap();
        assert_eq!(
            rule.next_after(dtstart, ny, utc("2027-03-14T12:00:00Z")),
            Some(utc("2027-03-14T13:00:00Z")) // 09:00 EDT, not 09:00 EST
        );
    }
}
