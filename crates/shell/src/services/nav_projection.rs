//! Navigation depends on task/project data and relative-label boundaries,
//! not on unrelated command or persistence wakeups.
use chrono::{DateTime, Utc};

#[derive(Default)]
pub(super) struct NavProjection {
    dirty: bool,
    projected_at: Option<DateTime<Utc>>,
    next_change: Option<DateTime<Utc>>,
}
impl NavProjection {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }
    pub fn due(&self, now: DateTime<Utc>) -> bool {
        self.dirty
            || self.projected_at.is_none_or(|previous| now < previous)
            || self.next_change.is_some_and(|next| now >= next)
    }
    pub fn projected(
        &mut self,
        now: DateTime<Utc>,
        timestamps: impl Iterator<Item = DateTime<Utc>>,
    ) {
        self.dirty = false;
        self.projected_at = Some(now);
        self.next_change = timestamps
            .filter_map(|then| next_label_change(then, now))
            .min();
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
    fn quiet_command_wakeups_do_not_rebuild_navigation() {
        let now = at(1_800_000_000);
        let mut cache = NavProjection::default();
        assert!(cache.due(now));
        cache.projected(now, [now].into_iter());
        let builds = (0..120)
            .filter(|tick| cache.due(now + chrono::Duration::milliseconds(tick * 200)))
            .count();
        assert_eq!(
            builds, 0,
            "unchanged drain/flush wakeups must not rebuild all rows"
        );
    }
    #[test]
    fn navigation_data_and_exact_label_boundaries_refresh_without_a_rate_cap() {
        let now = at(1_800_000_000);
        let mut cache = NavProjection::default();
        cache.projected(now, [now, now - chrono::Duration::seconds(59)].into_iter());
        assert!(!cache.due(now));
        assert!(!cache.due(now + chrono::Duration::milliseconds(999)));
        assert!(cache.due(now + chrono::Duration::seconds(1)));
        cache.projected(now, [now].into_iter());
        cache.invalidate();
        assert!(cache.due(now), "task/project changes publish immediately");
        cache.projected(now, [now].into_iter());
        assert!(
            cache.due(now - chrono::Duration::seconds(1)),
            "backward clock changes re-evaluate labels"
        );
        cache.projected(now, std::iter::empty());
        assert!(!cache.due(now + chrono::Duration::days(1)));
    }
    #[test]
    fn navigation_deadlines_match_the_actual_backend_label_function() {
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
