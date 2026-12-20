//! Persisted project membership for the left sidebar.
//!
//! This deliberately mirrors the desktop store instead of deriving membership
//! from every project returned by the backend. Removing a project from the
//! sidebar must keep its sessions out of the cross-project inbox. A session
//! that starts in a project afterwards (or in one this desktop never opened:
//! from the CLI, a delegation, an automation or the phone) brings the project
//! back, so new work is never invisible. A project registered after the
//! window last looked (`chro project add`, the phone) joins the sidebar too:
//! registering one is asking to work in it.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const STORAGE_KEY: &str = "chro.openProjectTabs";
/// When each project was last removed from the sidebar, by project id.
pub const REMOVALS_KEY: &str = "chro.removedProjectTabs";
/// The creation time of the newest project the sidebar has considered.
/// Projects created after it are new and join the sidebar.
pub const ADMITTED_THROUGH_KEY: &str = "chro.projectsAdmittedThrough";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenProjectTab {
    pub id: String,
    pub slug: Option<String>,
    pub name: String,
    pub workspace_path: Option<String>,
}

pub fn read(ui_state: &Map<String, Value>) -> Vec<OpenProjectTab> {
    ui_state
        .get(STORAGE_KEY)
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
                .filter(|entry: &OpenProjectTab| !entry.id.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Merge the asynchronously hydrated list with projects opened eagerly from
/// the current route. Persisted order wins; route-only entries are appended in
/// their existing order. This mirrors the baseline store's hydration barrier
/// and prevents a late UI-state response from making the active project vanish.
pub fn hydrate(
    stored: &[OpenProjectTab],
    eagerly_opened: &[OpenProjectTab],
) -> Vec<OpenProjectTab> {
    let mut merged = stored.to_vec();
    for project in eagerly_opened {
        if !merged.iter().any(|entry| entry.id == project.id) {
            merged.push(project.clone());
        }
    }
    merged
}

/// Resource navigation restores the saved tree without adding an Overview tab.
pub fn resource_layout(saved: Option<&workspace::PaneLayout>) -> workspace::PaneLayout {
    saved.cloned().unwrap_or_default()
}

/// Explicit project activation focuses Overview and preserves the saved resources.
pub fn land_on_overview(layout: &mut workspace::PaneLayout) {
    layout.open_tab(
        workspace::TabKind::Overview,
        workspace::OpenTabOptions::default(),
    );
}

/// Add or merge a project without changing its position, matching the Zustand
/// store used by the pinned desktop baseline.
pub fn open(entries: &[OpenProjectTab], tab: OpenProjectTab) -> Vec<OpenProjectTab> {
    let mut next = entries.to_vec();
    if let Some(existing) = next.iter_mut().find(|entry| entry.id == tab.id) {
        if tab.slug.is_some() {
            existing.slug = tab.slug;
        }
        if !tab.name.is_empty() {
            existing.name = tab.name;
        }
        if tab.workspace_path.is_some() {
            existing.workspace_path = tab.workspace_path;
        }
    } else {
        next.push(tab);
    }
    next
}

pub fn close(entries: &[OpenProjectTab], id: &str) -> Vec<OpenProjectTab> {
    entries
        .iter()
        .filter(|entry| entry.id != id)
        .cloned()
        .collect()
}

/// Reflect the project the window is showing into the open-project list.
/// Repositories are registered as open; the hidden scratch ("General")
/// project never is, because its sessions belong under Chats rather than
/// Projects. A scratch entry persisted by an earlier build is evicted on the
/// way through.
pub fn sync_route_project(
    entries: &[OpenProjectTab],
    project: &backend_protocol::Project,
) -> Vec<OpenProjectTab> {
    if project.is_general {
        close(entries, &project.id.to_string())
    } else {
        open(entries, from_project(project))
    }
}

/// Feed reconciliation may refresh an open entry, but cannot reopen one the
/// user removed. The scratch project is dropped: an entry for it can only be
/// left over from a build that mistook it for a repository.
pub fn refresh(
    entries: &[OpenProjectTab],
    projects: &[backend_protocol::Project],
) -> Vec<OpenProjectTab> {
    entries
        .iter()
        .filter_map(|entry| {
            match projects
                .iter()
                .find(|project| project.id.to_string() == entry.id)
            {
                Some(project) if project.is_general => None,
                Some(project) => Some(from_project(project)),
                None => Some(entry.clone()),
            }
        })
        .collect()
}

/// When the user last removed each project from the sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Removals(pub BTreeMap<String, DateTime<Utc>>);

pub fn read_removals(ui_state: &Map<String, Value>) -> Removals {
    Removals(
        ui_state
            .get(REMOVALS_KEY)
            .and_then(Value::as_object)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(id, at)| Some((id.clone(), at.as_str()?.parse().ok()?)))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// Records that the user removed `id` at `at`, in `ui_state`, and returns the
/// updated removals. The caller persists the `REMOVALS_KEY` value.
pub fn record_removal(ui_state: &mut Map<String, Value>, id: &str, at: DateTime<Utc>) -> Removals {
    let mut removals = read_removals(ui_state);
    removals.0.insert(id.to_string(), at);
    ui_state.insert(REMOVALS_KEY.into(), removals.to_value());
    removals
}

impl Removals {
    pub fn to_value(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|(id, at)| (id.clone(), Value::String(at.to_rfc3339())))
                .collect(),
        )
    }
}

/// Adds the projects that sessions were started in without the project being
/// open here: never opened, or removed before the session began. The scratch
/// project and projects the backend does not list are left alone.
pub fn admit_sessions(
    entries: &[OpenProjectTab],
    removals: &Removals,
    projects: &[backend_protocol::Project],
    tasks: &[backend_protocol::Task],
) -> Vec<OpenProjectTab> {
    let mut next = entries.to_vec();
    for task in tasks {
        let id = task.project_id.to_string();
        if next.iter().any(|entry| entry.id == id) {
            continue;
        }
        if removals
            .0
            .get(&id)
            .is_some_and(|removed| task.created_at <= *removed)
        {
            continue;
        }
        if let Some(project) = projects
            .iter()
            .find(|project| project.id == task.project_id && !project.is_general)
        {
            next.push(from_project(project));
        }
    }
    next
}

pub fn read_admitted_through(ui_state: &Map<String, Value>) -> Option<DateTime<Utc>> {
    ui_state
        .get(ADMITTED_THROUGH_KEY)
        .and_then(Value::as_str)
        .and_then(|at| at.parse().ok())
}

/// Adds the repositories created after `through` that are not open here,
/// unless the user removed one since it was created, and returns the list
/// with the newest creation time seen (never earlier than `through`), which
/// the caller stores so a project is admitted once.
pub fn admit_new_projects(
    entries: &[OpenProjectTab],
    removals: &Removals,
    projects: &[backend_protocol::Project],
    through: DateTime<Utc>,
) -> (Vec<OpenProjectTab>, DateTime<Utc>) {
    let mut next = entries.to_vec();
    let mut newest = through;
    for project in projects {
        newest = newest.max(project.created_at);
        if project.is_general || project.created_at <= through {
            continue;
        }
        let id = project.id.to_string();
        if next.iter().any(|entry| entry.id == id) {
            continue;
        }
        if removals
            .0
            .get(&id)
            .is_some_and(|removed| project.created_at <= *removed)
        {
            continue;
        }
        next.push(from_project(project));
    }
    (next, newest)
}

pub fn from_project(project: &backend_protocol::Project) -> OpenProjectTab {
    OpenProjectTab {
        id: project.id.to_string(),
        slug: project.slug.clone(),
        name: project.name.clone(),
        workspace_path: (!project.git_repo_path.is_empty()).then(|| project.git_repo_path.clone()),
    }
}

/// The projects a new-session picker offers: the chat project first, then the
/// open projects whose name or path contains `query`.
/// The General project new chats are created in. Older builds left General
/// projects on other chats roots; only the backend knows which one is
/// current, so this never falls back to another General project.
pub fn current_general(
    projects: &[backend_protocol::Project],
) -> Option<backend_protocol::ProjectId> {
    projects
        .iter()
        .find(|project| project.is_current_general)
        .map(|project| project.id)
}

pub fn choices(
    general: Option<backend_protocol::ProjectId>,
    open: &[OpenProjectTab],
    query: &str,
) -> Vec<backend_protocol::ProjectId> {
    let query = query.trim().to_lowercase();
    general
        .into_iter()
        .chain(open.iter().filter_map(|entry| {
            let id = entry.id.parse().ok()?;
            let matches = query.is_empty()
                || entry.name.to_lowercase().contains(&query)
                || entry
                    .workspace_path
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&query);
            matches.then_some(id)
        }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_resource_in_another_project_does_not_insert_home() {
        let mut fresh = resource_layout(None);
        fresh.open_tab(workspace::TabKind::Settings, Default::default());
        assert_eq!(fresh.tabs().len(), 1);
        let saved = fresh.clone();
        assert_eq!(resource_layout(Some(&saved)), saved);
    }

    #[test]
    fn removing_the_active_project_survives_subsequent_feed_refreshes() {
        let project = backend_project(41, "Active", false);
        let opened = sync_route_project(&[], &project);
        let removed = close(&opened, &project.id.to_string());
        assert!(refresh(&removed, std::slice::from_ref(&project)).is_empty());
        assert_eq!(sync_route_project(&removed, &project).len(), 1);
    }

    #[test]
    fn read_filters_malformed_entries_but_keeps_valid_order() {
        let mut state = Map::new();
        state.insert(
            STORAGE_KEY.into(),
            serde_json::json!([
                {"id":"one","slug":null,"name":"One","workspacePath":"/one"},
                {"id":3,"name":"bad"},
                {"id":"two","name":"Two"}
            ]),
        );
        let entries = read(&state);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(entries[1].workspace_path, None);
    }

    #[test]
    fn open_merges_metadata_in_place_and_preserves_existing_non_nulls() {
        let existing = OpenProjectTab {
            id: "one".into(),
            slug: Some("old-slug".into()),
            name: "Old".into(),
            workspace_path: Some("/old".into()),
        };
        let next = open(
            std::slice::from_ref(&existing),
            OpenProjectTab {
                id: "one".into(),
                slug: None,
                name: "New".into(),
                workspace_path: None,
            },
        );
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].slug.as_deref(), Some("old-slug"));
        assert_eq!(next[0].workspace_path.as_deref(), Some("/old"));
        assert_eq!(next[0].name, "New");
    }

    #[test]
    fn close_only_removes_the_requested_project() {
        let entries = ["one", "two"]
            .into_iter()
            .map(|id| OpenProjectTab {
                id: id.into(),
                slug: None,
                name: id.into(),
                workspace_path: None,
            })
            .collect::<Vec<_>>();
        assert_eq!(close(&entries, "one")[0].id, "two");
        assert_eq!(close(&entries, "missing"), entries);
    }

    #[test]
    fn hydration_preserves_stored_order_and_appends_eager_route_projects() {
        let project = |id: &str| OpenProjectTab {
            id: id.into(),
            slug: None,
            name: id.into(),
            workspace_path: Some(format!("/{id}")),
        };
        let stored = vec![project("stored"), project("shared")];
        let eager = vec![project("shared"), project("route")];
        assert_eq!(
            hydrate(&stored, &eager)
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["stored", "shared", "route"]
        );
    }

    fn backend_project(number: u128, name: &str, is_general: bool) -> backend_protocol::Project {
        let now = chrono::Utc::now();
        backend_protocol::Project {
            id: backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(number)),
            slug: Some(name.to_lowercase()),
            name: name.into(),
            git_repo_path: format!("/work/{}", name.to_lowercase()),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: now,
            updated_at: now,
            is_general,
            is_current_general: false,
        }
    }

    #[test]
    fn the_current_general_project_is_the_one_the_backend_names() {
        let repo = backend_project(1, "Repo", false);
        let legacy = backend_project(2, "General", true);
        let current = backend_project(3, "General", true);
        let current = backend_protocol::Project {
            is_current_general: true,
            ..current
        };

        assert_eq!(
            current_general(&[repo.clone(), legacy.clone(), current.clone()]),
            Some(current.id)
        );
        assert_eq!(current_general(&[repo, legacy]), None);
    }

    fn session_in(project: &backend_protocol::Project, created_at: &str) -> backend_protocol::Task {
        let created = chrono::DateTime::parse_from_rfc3339(created_at)
            .unwrap()
            .with_timezone(&chrono::Utc);
        backend_protocol::Task {
            title_pinned: false,
            id: backend_protocol::TaskId::from_uuid(uuid::Uuid::new_v4()),
            slug: None,
            project_id: project.id,
            parent_task_id: None,
            title: "session".into(),
            description: None,
            status: backend_protocol::TaskStatus::InProgress,
            due_at: None,
            branch: None,
            worktree_path: None,
            home_dir: None,
            icon: None,
            archived_at: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: created,
            updated_at: created,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            merge_state: None,
            archive_reason: None,
        }
    }

    #[test]
    fn a_session_started_elsewhere_brings_its_project_into_the_sidebar() {
        // A CLI run, a delegation, an automation or the phone can start a
        // session in a repository this desktop never opened.
        let opened = backend_project(1, "Opened", false);
        let elsewhere = backend_project(2, "Elsewhere", false);
        let general = backend_project(3, "General", true);
        let unknown = backend_project(4, "Unknown", false);
        let entries = vec![from_project(&opened)];
        let tasks = [
            session_in(&opened, "2026-12-01T00:00:00Z"),
            session_in(&elsewhere, "2026-12-01T00:00:00Z"),
            session_in(&elsewhere, "2026-12-02T00:00:00Z"),
            session_in(&general, "2026-12-01T00:00:00Z"),
            session_in(&unknown, "2026-12-01T00:00:00Z"),
        ];
        let projects = [opened.clone(), elsewhere.clone(), general];

        let next = admit_sessions(&entries, &Removals::default(), &projects, &tasks);
        assert_eq!(
            ids(&next),
            [opened.id.to_string(), elsewhere.id.to_string()]
        );
        assert_eq!(
            admit_sessions(&next, &Removals::default(), &projects, &tasks),
            next
        );
    }

    #[test]
    fn a_removed_project_stays_out_until_a_session_starts_in_it_afterwards() {
        let project = backend_project(1, "Removed", false);
        let mut state = Map::new();
        let removals = record_removal(
            &mut state,
            &project.id.to_string(),
            "2026-12-05T00:00:00Z".parse().unwrap(),
        );
        assert_eq!(read_removals(&state), removals);

        let older = [session_in(&project, "2026-12-04T23:59:59Z")];
        assert!(admit_sessions(&[], &removals, std::slice::from_ref(&project), &older).is_empty());

        let newer = [session_in(&project, "2026-12-05T00:00:01Z")];
        assert_eq!(
            ids(&admit_sessions(
                &[],
                &removals,
                std::slice::from_ref(&project),
                &newer
            )),
            [project.id.to_string()]
        );
    }

    fn created_at(project: backend_protocol::Project, at: &str) -> backend_protocol::Project {
        backend_protocol::Project {
            created_at: at.parse().unwrap(),
            ..project
        }
    }

    #[test]
    fn a_project_registered_after_the_window_looked_joins_the_sidebar_once() {
        let through: DateTime<Utc> = "2026-12-05T00:00:00Z".parse().unwrap();
        let old = created_at(backend_project(1, "Old", false), "2026-12-01T00:00:00Z");
        let added = created_at(backend_project(2, "Added", false), "2026-12-06T00:00:00Z");
        let general = created_at(backend_project(3, "General", true), "2026-12-07T00:00:00Z");
        let projects = [old, added.clone(), general.clone()];

        let (next, newest) = admit_new_projects(&[], &Removals::default(), &projects, through);
        assert_eq!(ids(&next), [added.id.to_string()]);
        assert_eq!(newest, general.created_at);

        // Removing it afterwards sticks: it is no longer newer than the mark.
        let (again, _) = admit_new_projects(&[], &Removals::default(), &projects, newest);
        assert!(again.is_empty());
    }

    #[test]
    fn a_new_project_removed_since_its_creation_stays_out() {
        let project = created_at(backend_project(1, "Added", false), "2026-12-06T00:00:00Z");
        let mut state = Map::new();
        let removals = record_removal(
            &mut state,
            &project.id.to_string(),
            "2026-12-06T00:00:01Z".parse().unwrap(),
        );
        let (next, _) = admit_new_projects(
            &[],
            &removals,
            std::slice::from_ref(&project),
            "2026-12-05T00:00:00Z".parse().unwrap(),
        );
        assert!(next.is_empty());
    }

    #[test]
    fn malformed_removals_are_ignored() {
        let mut state = Map::new();
        state.insert(
            REMOVALS_KEY.into(),
            serde_json::json!({"one": "2026-12-05T00:00:00Z", "two": "yesterday", "three": 3}),
        );
        assert_eq!(read_removals(&state).0.keys().collect::<Vec<_>>(), ["one"]);
    }

    fn ids(entries: &[OpenProjectTab]) -> Vec<String> {
        entries.iter().map(|entry| entry.id.clone()).collect()
    }

    #[test]
    fn route_sync_registers_a_repository_as_an_open_project() {
        let repo = backend_project(1, "Repo", false);
        assert_eq!(ids(&sync_route_project(&[], &repo)), [repo.id.to_string()]);
    }

    #[test]
    fn route_sync_never_registers_the_scratch_project() {
        let general = backend_project(2, "General", true);
        assert!(sync_route_project(&[], &general).is_empty());
    }

    #[test]
    fn route_sync_evicts_a_scratch_project_persisted_by_an_earlier_build() {
        let repo = backend_project(1, "Repo", false);
        let general = backend_project(2, "General", true);
        let persisted = vec![from_project(&repo), from_project(&general)];
        assert_eq!(
            ids(&sync_route_project(&persisted, &general)),
            [repo.id.to_string()]
        );
    }

    #[test]
    fn refresh_drops_a_scratch_project_that_slipped_into_the_list() {
        let repo = backend_project(1, "Repo", false);
        let general = backend_project(2, "General", true);
        let persisted = vec![from_project(&repo), from_project(&general)];
        assert_eq!(
            ids(&refresh(&persisted, &[repo.clone(), general])),
            [repo.id.to_string()]
        );
    }

    #[test]
    fn project_landing_focuses_one_overview_without_discarding_saved_tabs() {
        let mut layout =
            workspace::PaneLayout::with_tab(workspace::Tab::new(workspace::TabKind::Settings));
        land_on_overview(&mut layout);
        land_on_overview(&mut layout);
        assert!(matches!(
            layout.active_tab().map(|tab| &tab.kind),
            Some(workspace::TabKind::Overview)
        ));
        assert_eq!(layout.tabs().len(), 2);
    }

    #[test]
    fn project_choices_lead_with_the_chat_project_and_filter_open_projects_by_query() {
        let general = backend_project(9, "Chats", true);
        let repo = from_project(&backend_project(1, "Repo", false));
        let notes = from_project(&backend_project(2, "Notes", false));
        let open = [repo.clone(), notes.clone()];
        let id = |entry: &OpenProjectTab| entry.id.parse().unwrap();

        assert_eq!(
            choices(Some(general.id), &open, ""),
            vec![general.id, id(&repo), id(&notes)]
        );
        // The query matches names and paths; the chat project always stays.
        assert_eq!(
            choices(Some(general.id), &open, "work/no"),
            vec![general.id, id(&notes)]
        );
        assert_eq!(choices(None, &open, "REPO"), vec![id(&repo)]);
        // An entry whose id is not a project id is never offered.
        let broken = OpenProjectTab {
            id: "not-a-uuid".into(),
            ..repo
        };
        assert!(choices(None, &[broken], "").is_empty());
    }
}
