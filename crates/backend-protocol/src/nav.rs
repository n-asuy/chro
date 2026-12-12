//! The compact relative-time label the session lists show beside each
//! session. Pure and time-parameterized so the labels are testable without a
//! clock.

use chrono::{DateTime, Utc};

/// Compact relative-time label matching the reference session list
/// (`now`, `5m`, `3h`, `2d`, `1w`, `4mo`, `1y`). Future timestamps clamp to
/// `now`. Weeks stop at a month and months at a year, so an old session reads
/// as `4mo` rather than an unbounded week count.
pub fn relative_time(then: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - then).num_seconds().max(0);
    let minutes = secs / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if minutes < 1 {
        "now".to_string()
    } else if minutes < 60 {
        format!("{minutes}m")
    } else if hours < 24 {
        format!("{hours}h")
    } else if days < 7 {
        format!("{days}d")
    } else if days < 30 {
        format!("{}w", days / 7)
    } else if days < 365 {
        format!("{}mo", days / 30)
    } else {
        format!("{}y", days / 365)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn relative_time_buckets() {
        let now = at("2026-07-19T12:00:00Z");
        assert_eq!(relative_time(at("2026-07-19T11:59:30Z"), now), "now");
        assert_eq!(relative_time(at("2026-07-19T11:40:00Z"), now), "20m");
        assert_eq!(relative_time(at("2026-07-19T06:00:00Z"), now), "6h");
        assert_eq!(relative_time(at("2026-07-18T12:00:00Z"), now), "1d");
        assert_eq!(relative_time(at("2026-07-05T12:00:00Z"), now), "2w");
        // Weeks stop at a month, months at a year.
        assert_eq!(relative_time(at("2026-06-12T12:00:00Z"), now), "1mo");
        assert_eq!(relative_time(at("2026-03-01T12:00:00Z"), now), "4mo");
        assert_eq!(relative_time(at("2025-07-19T12:00:00Z"), now), "1y");
        // Future timestamps do not go negative.
        assert_eq!(relative_time(at("2026-07-19T13:00:00Z"), now), "now");
    }
}
