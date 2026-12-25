//! What a pending question or approval shows besides its text: the answer
//! the agent recommends and how long the agent still waits. Pure and
//! locale-free, so every client words them its own way.

use chrono::{DateTime, Utc};
use std::time::Duration;

/// `label` without the recommendation mark agents append to it, and whether
/// it carried one. The mark is "Recommended" (or "推奨") in half-width or
/// full-width parentheses at the end. The answer sent back keeps the label
/// as the agent wrote it; only the screen drops the mark.
pub fn split_recommended(label: &str) -> (&str, bool) {
    const MARKS: [&str; 2] = ["recommended", "推奨"];
    let trimmed = label.trim();
    let marked = trimmed
        .strip_suffix([')', '）'])
        .and_then(|rest| rest.rsplit_once(['(', '（']))
        .filter(|(text, mark)| {
            let mark = mark.trim().to_lowercase();
            !text.trim().is_empty() && MARKS.contains(&mark.as_str())
        });
    match marked {
        Some((text, _)) => (text.trim_end(), true),
        None => (trimmed, false),
    }
}

/// The time before an approval times out, in whole minutes. The usual
/// timeout is an hour, which reads as "60 min" rather than "1 hr".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeLeft {
    UnderAMinute,
    Minutes(i64),
    Hours(i64),
    HoursAndMinutes(i64, i64),
}

impl TimeLeft {
    pub fn until(timeout_at: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let minutes = (timeout_at - now).num_minutes();
        match (minutes / 60, minutes % 60) {
            _ if minutes < 1 => Self::UnderAMinute,
            (0, minutes) => Self::Minutes(minutes),
            (1, 0) => Self::Minutes(60),
            (hours, 0) => Self::Hours(hours),
            (hours, minutes) => Self::HoursAndMinutes(hours, minutes),
        }
    }

    /// How long until [`Self::until`] reads differently, or `None` once it
    /// no longer changes (under a minute left).
    pub fn next_change(timeout_at: DateTime<Utc>, now: DateTime<Utc>) -> Option<Duration> {
        let left = (timeout_at - now).num_milliseconds();
        // Just past the minute boundary, so the next reading has moved on.
        (left >= 60_000).then(|| Duration::from_millis(left as u64 % 60_000 + 50))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_recommended_drops_only_a_trailing_mark() {
        for (label, shown) in [
            ("Use WebP (Recommended)", ("Use WebP", true)),
            ("Use WebP (recommended) ", ("Use WebP", true)),
            ("移す（Recommended）", ("移す", true)),
            ("移す（推奨）", ("移す", true)),
            ("Keep (as is) (Recommended)", ("Keep (as is)", true)),
            (
                "Recommended settings (default)",
                ("Recommended settings (default)", false),
            ),
            (
                "Not (Recommended) for production",
                ("Not (Recommended) for production", false),
            ),
            ("(Recommended)", ("(Recommended)", false)),
            ("Plain", ("Plain", false)),
        ] {
            assert_eq!(split_recommended(label), shown, "{label}");
        }
    }

    #[test]
    fn time_left_counts_whole_minutes() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let left = |seconds: i64| TimeLeft::until(now + chrono::Duration::seconds(seconds), now);
        assert_eq!(left(3600), TimeLeft::Minutes(60));
        assert_eq!(left(57 * 60 + 59), TimeLeft::Minutes(57));
        assert_eq!(left(60), TimeLeft::Minutes(1));
        assert_eq!(left(59), TimeLeft::UnderAMinute);
        assert_eq!(left(-5), TimeLeft::UnderAMinute);
        assert_eq!(left(2 * 3600), TimeLeft::Hours(2));
        assert_eq!(left(3600 + 61), TimeLeft::HoursAndMinutes(1, 1));
    }

    #[test]
    fn the_reading_changes_just_after_each_minute_until_the_last() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let next =
            |millis: i64| TimeLeft::next_change(now + chrono::Duration::milliseconds(millis), now);
        assert_eq!(next(57 * 60_000 + 1_000), Some(Duration::from_millis(1050)));
        assert_eq!(next(60_000), Some(Duration::from_millis(50)));
        assert_eq!(next(59_999), None);
        assert_eq!(next(-1), None);
        // The wait lands where the reading has moved on.
        let timeout_at = now + chrono::Duration::milliseconds(3 * 60_000 + 400);
        let wait = TimeLeft::next_change(timeout_at, now).unwrap();
        let later = now + chrono::Duration::from_std(wait).unwrap();
        assert_eq!(TimeLeft::until(timeout_at, now), TimeLeft::Minutes(3));
        assert_eq!(TimeLeft::until(timeout_at, later), TimeLeft::Minutes(2));
    }
}
