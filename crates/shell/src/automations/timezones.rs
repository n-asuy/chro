//! The time zones the automation dialog offers. Their localized names and
//! the machine's zone come from the host clock.

/// The zones the dialog offers: the canonical region/city names, with
/// `current` first when it is not among them.
pub(crate) fn timezones(current: &str) -> Vec<&'static str> {
    const REGIONS: [&str; 10] = [
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Europe",
        "Indian",
        "Pacific",
    ];
    let mut zones: Vec<&'static str> = chrono_tz::TZ_VARIANTS
        .iter()
        .map(|tz| tz.name())
        .filter(|name| {
            *name == "UTC"
                || name
                    .split_once('/')
                    .is_some_and(|(region, _)| REGIONS.contains(&region))
        })
        .collect();
    zones.sort_unstable();
    if !zones.contains(&current) {
        if let Some(tz) = super::format::parse_timezone(current) {
            zones.insert(0, tz.name());
        }
    }
    zones
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zone_list_holds_region_names_and_the_current_zone() {
        let zones = timezones("Asia/Tokyo");
        assert!(zones.contains(&"Asia/Tokyo"));
        assert!(zones.contains(&"UTC"));
        assert!(!zones.contains(&"Japan"), "legacy aliases are left out");
        assert_eq!(timezones("Japan")[0], "Japan", "an alias in use stays");
    }
}
