//! Strict `chro://` link parsing and process-wide handoff.
//!
//! GPUI delivers links before or after the first window exists. The platform
//! callback therefore writes into a small FIFO which the shell drains on its
//! normal UI tick. Navigation itself remains owned by the shell so it can wait
//! for backend metadata without losing a cold-start link.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::sync::{Mutex, OnceLock};

use backend_protocol::{ProjectId, RunId, TaskId};

use crate::settings_view::SettingsSection;

const SCHEME_PREFIX: &str = "chro://";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepLinkTarget {
    Home,
    Project(ProjectId),
    Task(TaskId),
    Run(RunId),
    /// The settings, at one section when named: `chro://settings/editor`.
    Settings(Option<SettingsSection>),
}

impl DeepLinkTarget {
    pub fn description(self) -> String {
        match self {
            Self::Home => "home".into(),
            Self::Project(id) => format!("project {id}"),
            Self::Task(id) => format!("task {id}"),
            Self::Run(id) => format!("run {id}"),
            Self::Settings(None) => "settings".into(),
            Self::Settings(Some(section)) => format!("{} settings", section.key()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeepLinkError {
    message: String,
}

impl std::fmt::Display for DeepLinkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub fn parse(raw: &str) -> Result<DeepLinkTarget, DeepLinkError> {
    let route = raw
        .strip_prefix(SCHEME_PREFIX)
        .ok_or_else(|| invalid(raw))?;
    if route.is_empty()
        || route.contains(['?', '#', '%', '\\'])
        || route.chars().any(char::is_whitespace)
    {
        return Err(invalid(raw));
    }
    if route == "home" {
        return Ok(DeepLinkTarget::Home);
    }
    if route == "settings" {
        return Ok(DeepLinkTarget::Settings(None));
    }
    if let Some(section) = route.strip_prefix("settings/") {
        return SettingsSection::from_control(section)
            .map(|section| DeepLinkTarget::Settings(Some(section)))
            .ok_or_else(|| invalid(raw));
    }

    let mut segments = route.split('/');
    let kind = segments.next().unwrap_or_default();
    let id = segments.next().unwrap_or_default();
    if id.is_empty() || segments.next().is_some() {
        return Err(invalid(raw));
    }
    let uuid = id.parse::<uuid::Uuid>().map_err(|_| invalid(raw))?;
    if uuid.to_string() != id {
        return Err(invalid(raw));
    }

    match kind {
        "project" => Ok(DeepLinkTarget::Project(ProjectId::from_uuid(uuid))),
        "task" => Ok(DeepLinkTarget::Task(TaskId::from_uuid(uuid))),
        "run" => Ok(DeepLinkTarget::Run(RunId::from_uuid(uuid))),
        _ => Err(invalid(raw)),
    }
}

fn invalid(raw: &str) -> DeepLinkError {
    DeepLinkError {
        message: format!("Unsupported Chro link: {raw}"),
    }
}

fn inbox() -> &'static Mutex<VecDeque<String>> {
    static INBOX: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    INBOX.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub fn has_pending_urls() -> bool {
    !inbox().lock().expect("deep-link inbox").is_empty()
}

/// GPUI's platform callback entry point.
pub fn enqueue_urls(urls: Vec<String>) {
    if urls.is_empty() {
        return;
    }
    let mut queue = inbox()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.extend(urls);
}

pub fn drain_urls() -> Vec<String> {
    let mut queue = inbox()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.drain(..).collect()
}

pub fn urls_from_args(args: impl IntoIterator<Item = OsString>) -> Vec<String> {
    args.into_iter()
        .skip(1)
        .filter_map(|argument| argument.into_string().ok())
        .filter(|argument| argument.starts_with(SCHEME_PREFIX))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "12345678-1234-4abc-8def-1234567890ab";

    #[test]
    fn parses_only_canonical_routes() {
        assert_eq!(parse("chro://home").unwrap(), DeepLinkTarget::Home);
        assert_eq!(
            parse(&format!("chro://project/{ID}")).unwrap(),
            DeepLinkTarget::Project(ProjectId::from_uuid(ID.parse().unwrap()))
        );
        assert_eq!(
            parse(&format!("chro://task/{ID}")).unwrap(),
            DeepLinkTarget::Task(TaskId::from_uuid(ID.parse().unwrap()))
        );
        assert_eq!(
            parse(&format!("chro://run/{ID}")).unwrap(),
            DeepLinkTarget::Run(RunId::from_uuid(ID.parse().unwrap()))
        );
    }

    #[test]
    fn settings_links_name_a_section_or_none() {
        assert_eq!(
            parse("chro://settings").unwrap(),
            DeepLinkTarget::Settings(None)
        );
        assert_eq!(
            parse("chro://settings/editor").unwrap(),
            DeepLinkTarget::Settings(Some(SettingsSection::Editor))
        );
        for (section, key, _) in SettingsSection::ALL {
            assert_eq!(
                parse(&format!("chro://settings/{key}")).unwrap(),
                DeepLinkTarget::Settings(Some(section))
            );
        }
        for alias in ["cloud", "locations"] {
            assert_eq!(
                parse(&format!("chro://settings/{alias}")).unwrap(),
                DeepLinkTarget::Settings(Some(SettingsSection::CloudLocations))
            );
        }
        assert!(parse("chro://settings/nope").is_err());
        assert!(parse("chro://settings/").is_err());
    }

    #[test]
    fn rejects_ambiguous_or_noncanonical_links() {
        for raw in [
            "https://home",
            "CHRO://home",
            "chro://",
            "chro://home/",
            "chro://project",
            "chro://project/not-a-uuid",
            "chro://project/1234567812344abc8def1234567890ab",
            "chro://project/12345678-1234-4ABC-8def-1234567890ab",
            "chro://project/12345678-1234-4abc-8def-1234567890ab/more",
            "chro://project/12345678-1234-4abc-8def-1234567890ab?tab=files",
            "chro://project/12345678-1234-4abc-8def-1234567890ab#files",
            "chro://project%2f12345678-1234-4abc-8def-1234567890ab",
            "chro://user@project/12345678-1234-4abc-8def-1234567890ab",
            "chro://project:42/12345678-1234-4abc-8def-1234567890ab",
        ] {
            assert!(parse(raw).is_err(), "accepted {raw}");
        }
    }

    #[test]
    fn extracts_only_deep_links_from_process_arguments_in_order() {
        assert_eq!(
            urls_from_args(
                [
                    "chro-gpui",
                    "--data-dir=/tmp/chro",
                    "chro://home",
                    "chro://task/12345678-1234-4abc-8def-1234567890ab",
                ]
                .map(OsString::from)
            ),
            vec![
                "chro://home".to_string(),
                "chro://task/12345678-1234-4abc-8def-1234567890ab".to_string(),
            ]
        );
    }
}
