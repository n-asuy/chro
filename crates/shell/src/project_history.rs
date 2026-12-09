//! Exact renderer-independent project-history contract used by the original
//! project switcher. The server owns the JSON map; this module validates and
//! updates only the `chro.recentWorkspaces` entry.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::{Mutex, OnceLock};

pub const STORAGE_KEY: &str = "chro.recentWorkspaces";
pub const MAX_RECENT_WORKSPACES: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentWorkspaceMeta {
    pub project_id: Option<String>,
    pub project_slug: Option<String>,
    pub project_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentWorkspace {
    pub path: String,
    pub last_opened_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

#[derive(Default)]
struct SharedRecents {
    initialized: bool,
    entries: Vec<RecentWorkspace>,
}

static SHARED_RECENTS: OnceLock<Mutex<SharedRecents>> = OnceLock::new();

/// Startup follows the persisted most-recent order after hydration. Explicit routes win.
pub fn startup_path(ui_state: &Map<String, Value>, explicit_destination: bool) -> Option<String> {
    if explicit_destination {
        None
    } else {
        read(ui_state).first().map(|recent| recent.path.clone())
    }
}

/// The original welcome escape is available only with recent workspace state,
/// independently of the build profile.
pub fn can_skip_onboarding(ui_state: &Map<String, Value>) -> bool {
    !read(ui_state).is_empty()
}

pub fn read(ui_state: &Map<String, Value>) -> Vec<RecentWorkspace> {
    ui_state
        .get(STORAGE_KEY)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .take(MAX_RECENT_WORKSPACES)
        .collect()
}

#[cfg(test)]
pub fn touch(
    ui_state: &Map<String, Value>,
    path: &str,
    meta: RecentWorkspaceMeta,
    now_ms: u64,
) -> Vec<RecentWorkspace> {
    touch_entries(read(ui_state), path, meta, now_ms)
}

/// Serializes recent-workspace mutations across windows so a window with a
/// stale backend snapshot cannot replace entries just written by another one.
pub fn touch_shared(
    ui_state: &Map<String, Value>,
    path: &str,
    meta: RecentWorkspaceMeta,
    now_ms: u64,
) -> Vec<RecentWorkspace> {
    let shared = SHARED_RECENTS.get_or_init(|| Mutex::new(SharedRecents::default()));
    let mut shared = shared.lock().expect("shared recent workspace state");
    if !shared.initialized {
        shared.entries = read(ui_state);
        shared.initialized = true;
    }
    shared.entries = touch_entries(std::mem::take(&mut shared.entries), path, meta, now_ms);
    shared.entries.clone()
}

fn touch_entries(
    previous: Vec<RecentWorkspace>,
    path: &str,
    meta: RecentWorkspaceMeta,
    now_ms: u64,
) -> Vec<RecentWorkspace> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return previous;
    }

    let normalized = normalize_path_for_compare(trimmed);
    let prior = previous
        .iter()
        .find(|entry| normalize_path_for_compare(&entry.path) == normalized);
    let mut next = vec![RecentWorkspace {
        path: trimmed.to_string(),
        last_opened_at: now_ms,
        project_id: meta
            .project_id
            .or_else(|| prior.and_then(|entry| entry.project_id.clone())),
        project_slug: meta
            .project_slug
            .or_else(|| prior.and_then(|entry| entry.project_slug.clone())),
        project_name: meta
            .project_name
            .or_else(|| prior.and_then(|entry| entry.project_name.clone())),
    }];
    next.extend(
        previous
            .into_iter()
            .filter(|entry| normalize_path_for_compare(&entry.path) != normalized),
    );
    next.truncate(MAX_RECENT_WORKSPACES);
    next
}

/// Matches the original JS normalization: trim, convert slash runs to `/`,
/// preserve `C:/`, and strip one trailing separator everywhere else.
pub fn normalize_path_for_compare(input: &str) -> String {
    let mut normalized = String::with_capacity(input.len());
    let mut previous_was_slash = false;
    for ch in input.trim().chars() {
        let is_slash = ch == '/' || ch == '\\';
        if is_slash {
            if !previous_was_slash {
                normalized.push('/');
            }
        } else {
            normalized.push(ch);
        }
        previous_was_slash = is_slash;
    }
    let bytes = normalized.as_bytes();
    let windows_root =
        bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/';
    if !windows_root && normalized.ends_with('/') {
        normalized.pop();
    }
    normalized
}

pub fn folder_label_from_path(path: &str) -> String {
    let normalized = normalize_path_for_compare(path);
    if normalized.is_empty() {
        return path.to_string();
    }
    if normalized.len() == 3
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.ends_with(":/")
    {
        return normalized;
    }
    normalized
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or(&normalized)
        .to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_welcome_escape_depends_on_recent_workspace_state() {
        let mut state = serde_json::Map::new();
        assert!(!super::can_skip_onboarding(&state));
        state.insert(
            super::STORAGE_KEY.into(),
            serde_json::json!([
                {"path":"/tmp/recent-workspace","lastOpenedAt":1}
            ]),
        );
        assert!(super::can_skip_onboarding(&state));
        state.insert(super::STORAGE_KEY.into(), serde_json::json!([]));
        assert!(!super::can_skip_onboarding(&state));
    }

    use super::*;

    #[test]
    fn returning_launch_reopens_the_first_recent_and_preserves_explicit_routes() {
        let mut state = Map::new();
        assert_eq!(startup_path(&state, false), None);
        state.insert(
            STORAGE_KEY.into(),
            serde_json::json!([
                {"path":"/latest", "lastOpenedAt":2},
                {"path":"/older", "lastOpenedAt":1}
            ]),
        );
        assert_eq!(startup_path(&state, false).as_deref(), Some("/latest"));
        assert_eq!(startup_path(&state, true), None);
    }

    #[test]
    fn path_normalization_matches_the_original_cross_platform_rules() {
        assert_eq!(normalize_path_for_compare(" /tmp//repo/ "), "/tmp/repo");
        assert_eq!(
            normalize_path_for_compare(r"C:\\work\\repo\\"),
            "C:/work/repo"
        );
        assert_eq!(normalize_path_for_compare("C:/"), "C:/");
        assert_eq!(folder_label_from_path("/tmp/repo/"), "repo");
        assert_eq!(folder_label_from_path("C:/"), "C:/");
    }

    #[test]
    fn touch_deduplicates_preserves_metadata_and_caps_at_five() {
        let mut ui_state = Map::new();
        let initial = (0..5)
            .map(|index| RecentWorkspace {
                path: format!("/repo/{index}"),
                last_opened_at: index,
                project_id: Some(format!("id-{index}")),
                project_slug: None,
                project_name: Some(format!("Repo {index}")),
            })
            .collect::<Vec<_>>();
        ui_state.insert(STORAGE_KEY.into(), serde_json::to_value(initial).unwrap());

        let next = touch(&ui_state, "/repo//2/", RecentWorkspaceMeta::default(), 99);
        assert_eq!(next.len(), 5);
        assert_eq!(next[0].path, "/repo//2/");
        assert_eq!(next[0].project_id.as_deref(), Some("id-2"));
        assert_eq!(next[0].project_name.as_deref(), Some("Repo 2"));
        assert_eq!(
            next.iter()
                .filter(|entry| normalize_path_for_compare(&entry.path) == "/repo/2")
                .count(),
            1
        );
    }

    #[test]
    fn malformed_entries_are_ignored_instead_of_poisoning_history() {
        let mut ui_state = Map::new();
        ui_state.insert(
            STORAGE_KEY.into(),
            serde_json::json!([
                null,
                {"path": 1, "lastOpenedAt": 3},
                {"path": "/valid", "lastOpenedAt": 4}
            ]),
        );
        assert_eq!(read(&ui_state).len(), 1);
        assert_eq!(read(&ui_state)[0].path, "/valid");
    }

    #[test]
    fn shared_recent_coordinator_preserves_stale_window_updates() {
        let mut shared = SharedRecents {
            initialized: true,
            entries: Vec::new(),
        };
        shared.entries = touch_entries(
            std::mem::take(&mut shared.entries),
            "/one",
            RecentWorkspaceMeta::default(),
            1,
        );
        shared.entries = touch_entries(
            std::mem::take(&mut shared.entries),
            "/two",
            RecentWorkspaceMeta::default(),
            2,
        );

        assert_eq!(shared.entries.len(), 2);
        assert_eq!(shared.entries[0].path, "/two");
        assert_eq!(shared.entries[1].path, "/one");
    }
}
