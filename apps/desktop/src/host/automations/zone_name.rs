//! Platform time zone database lookups behind the automation zone picker and
//! `Clock::{environment, timezone_name}`.

/// A zone's localized generic name ("Japan Standard Time", "日本標準時") for
/// a BCP 47 language tag, from the platform's time zone database. `None`
/// keeps the IANA id: unknown zones, empty names and platforms without a
/// localized database.
#[cfg(target_os = "macos")]
pub(crate) fn generic_name(timezone: &str, language_tag: &str) -> Option<String> {
    use objc2_foundation::{NSLocale, NSString, NSTimeZone, NSTimeZoneNameStyle};

    let zone = NSTimeZone::timeZoneWithName(&NSString::from_str(timezone))?;
    let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(language_tag));
    zone.localizedName_locale(NSTimeZoneNameStyle::Generic, Some(&locale))
        .map(|name| name.to_string())
        .filter(|name| !name.is_empty())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn generic_name(_timezone: &str, _language_tag: &str) -> Option<String> {
    None
}

/// The IANA name the operating system reports for this machine, when it
/// reports one.
pub(crate) fn system_timezone() -> Option<String> {
    iana_time_zone::get_timezone().ok()
}
