//! When the relative-time labels the session lists show ("now", "5m", "3h")
//! next change. A label is drawn from its session's timestamp and the clock,
//! so it changes without any data changing; this schedules that moment from
//! the listed sessions and nothing else, so command or persistence wakeups
//! never refresh the lists.
use chrono::{DateTime, Utc};

#[derive(Default)]
pub(super) struct RelativeTimeClock {
    /// When the labels were last scheduled; a clock that moves back past it
    /// can show any label.
    scheduled_at: Option<DateTime<Utc>>,
    next_change: Option<DateTime<Utc>>,
}

impl RelativeTimeClock {
    /// Schedules the next label change of sessions updated at `timestamps`,
    /// whose labels are drawn as of `now`.
    pub fn schedule(
        &mut self,
        now: DateTime<Utc>,
        timestamps: impl Iterator<Item = DateTime<Utc>>,
    ) {
        self.scheduled_at = Some(now);
        self.next_change = timestamps
            .filter_map(|then| next_label_change(then, now))
            .min();
    }

    /// Whether a label drawn at the last schedule reads differently at `now`.
    pub fn elapsed(&self, now: DateTime<Utc>) -> bool {
        self.scheduled_at.is_some_and(|scheduled| now < scheduled)
            || self.next_change.is_some_and(|next| now >= next)
    }
}

fn next_label_change(then: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let age = (now - then).num_seconds().max(0);
    let (unit, limit) = match age {
        0..60 => (60, 60),
        60..3600 => (60, 3600),
        3600..86400 => (3600, 86400),
        86400..604800 => (86400, 604800),
        604800..2592000 => (604800, 2592000),
        2592000..31536000 => (2592000, 31536000),
        _ => (31536000, i64::MAX),
    };
    let next = (age / unit + 1).saturating_mul(unit).min(limit);
    then.checked_add_signed(chrono::Duration::seconds(next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 125_000_000).unwrap()
    }

    #[test]
    fn nothing_elapses_before_the_first_schedule_or_between_boundaries() {
        let now = at(1_800_000_000);
        let mut clock = RelativeTimeClock::default();
        assert!(!clock.elapsed(now), "no session is listed yet");
        clock.schedule(now, [now].into_iter());
        let refreshes = (0..120)
            .filter(|tick| clock.elapsed(now + chrono::Duration::milliseconds(tick * 200)))
            .count();
        assert_eq!(
            refreshes, 0,
            "wakeups inside a label's minute must not refresh the lists"
        );
    }

    #[test]
    fn exact_label_boundaries_and_a_clock_moving_back_elapse() {
        let now = at(1_800_000_000);
        let mut clock = RelativeTimeClock::default();
        clock.schedule(now, [now, now - chrono::Duration::seconds(59)].into_iter());
        assert!(!clock.elapsed(now));
        assert!(!clock.elapsed(now + chrono::Duration::milliseconds(999)));
        assert!(clock.elapsed(now + chrono::Duration::seconds(1)));
        clock.schedule(now, [now].into_iter());
        assert!(
            clock.elapsed(now - chrono::Duration::seconds(1)),
            "backward clock changes re-evaluate labels"
        );
        clock.schedule(now, std::iter::empty());
        assert!(!clock.elapsed(now + chrono::Duration::days(1)));
    }

    #[test]
    fn deadlines_match_the_actual_backend_label_function() {
        let then = at(1_700_000_000);
        for seconds in [
            -600, -1, 0, 59, 60, 3599, 3600, 86399, 86400, 604799, 604800, 2591999, 2592000,
            31535999, 31536000, 63072000,
        ] {
            let now = then + chrono::Duration::seconds(seconds);
            let next = next_label_change(then, now).unwrap();
            let label = backend_protocol::relative_time(then, now);
            assert!(next > now);
            assert_eq!(
                backend_protocol::relative_time(then, next - chrono::Duration::nanoseconds(1)),
                label,
                "age={seconds}"
            );
            assert_ne!(
                backend_protocol::relative_time(then, next),
                label,
                "age={seconds}"
            );
        }
    }
}
