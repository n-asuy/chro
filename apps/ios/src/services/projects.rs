//! The desktop's projects: the open tabs (`chro.openProjectTabs`) and recent
//! workspaces (`chro.recentWorkspaces`) live in the UI state, the project
//! records (badge colour, General flag) in `GET /rpc/projects`. Opening a
//! folder as a workspace, the folder browser and per-project sidebar settings.
use super::ui_state::{UiSnapshot, UiStateService};
use super::Client;
use crate::api::ApiError;
use chrono::{DateTime, Utc};
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use server_contract::operator::ErrorCode;
use server_contract::{EnsureProjectRequest, SetProjectBadgeColorRequest};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tokio::sync::watch;

pub mod keys {
    /// `[{id, slug, name, workspacePath}]` (open-projects-store.ts).
    pub const OPEN_TABS: &str = "chro.openProjectTabs";
    /// `[{path, lastOpenedAt (ms), projectId?, projectSlug?, projectName?}]`, newest first.
    pub const RECENT_WORKSPACES: &str = "chro.recentWorkspaces";
}

/// "Open another project" shows at most five recent workspaces.
pub const MAX_RECENT_WORKSPACES: usize = 5;

/// A project as the left panel and the project switcher know it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub path: String,
    pub is_git_repository: bool,
    /// A preset name (`red`, `blue`, ...) or a `#rrggbb` hex; None draws no badge.
    pub badge_color: Option<String>,
}

/// One record of `GET /rpc/projects` (projects.rs `ProjectsEnvelope`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ProjectRow {
    pub id: String,
    #[serde(default)]
    pub slug: Option<String>,
    pub name: String,
    pub git_repo_path: String,
    #[serde(default)]
    pub badge_color: Option<String>,
    #[serde(default)]
    pub is_general: bool,
}

impl ProjectRow {
    pub fn summary(&self) -> ProjectSummary {
        ProjectSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            path: self.git_repo_path.clone(),
            is_git_repository: !self.is_general,
            badge_color: self.badge_color.clone(),
        }
    }
}

/// `{project, is_general}` of the project writes.
#[derive(Deserialize)]
struct ProjectEnvelope {
    project: ProjectRecord,
    #[serde(default)]
    is_general: bool,
}

#[derive(Deserialize)]
struct ProjectRecord {
    id: String,
    #[serde(default)]
    slug: Option<String>,
    name: String,
    git_repo_path: String,
    #[serde(default)]
    badge_color: Option<String>,
}

impl ProjectEnvelope {
    fn row(self) -> ProjectRow {
        ProjectRow {
            id: self.project.id,
            slug: self.project.slug,
            name: self.project.name,
            git_repo_path: self.project.git_repo_path,
            badge_color: self.project.badge_color,
            is_general: self.is_general,
        }
    }
}

#[derive(Deserialize)]
struct ProjectList {
    projects: Vec<ProjectRow>,
}

/// The workspace's projects as the left panel needs them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ProjectsState {
    /// Projects open in the sidebar, in the order they were opened.
    pub open_projects: Vec<ProjectSummary>,
    /// Recently opened, newest first (at most five).
    pub recents: Vec<ProjectSummary>,
    /// The hidden General project(s) that hold scratch chats.
    pub scratch_project_ids: BTreeSet<String>,
    /// The lists are the active host's (before it answers they are empty).
    pub is_loaded: bool,
}

impl ProjectsState {
    /// The open tabs and recents of the UI state, completed by the records.
    pub fn derive(ui: &UiSnapshot, rows: &[ProjectRow]) -> Self {
        let by_id: HashMap<&str, &ProjectRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let mut open_projects = Vec::new();
        for tab in array(ui.value(keys::OPEN_TABS)) {
            let (Some(id), Some(name)) = (str_field(tab, "id"), str_field(tab, "name")) else {
                continue;
            };
            open_projects.push(match by_id.get(id) {
                Some(row) => row.summary(),
                None => ProjectSummary {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    path: str_field(tab, "workspacePath").unwrap_or("").to_owned(),
                    is_git_repository: true,
                    badge_color: None,
                },
            });
        }
        let mut recents = Vec::new();
        for entry in array(ui.value(keys::RECENT_WORKSPACES))
            .iter()
            .take(MAX_RECENT_WORKSPACES)
        {
            let Some(path) = str_field(entry, "path") else {
                continue;
            };
            let project_id = str_field(entry, "projectId");
            let row = project_id
                .and_then(|id| by_id.get(id).copied())
                .or_else(|| rows.iter().find(|r| same_path(&r.git_repo_path, path)));
            if let Some(row) = row {
                recents.push(row.summary());
            } else if let Some(id) = project_id {
                let name = str_field(entry, "projectName")
                    .map(str::to_owned)
                    .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned());
                recents.push(ProjectSummary {
                    id: id.to_owned(),
                    name,
                    path: path.to_owned(),
                    is_git_repository: true,
                    badge_color: None,
                });
            }
        }
        Self {
            open_projects,
            recents,
            scratch_project_ids: rows
                .iter()
                .filter(|r| r.is_general)
                .map(|r| r.id.clone())
                .collect(),
            is_loaded: ui.loaded,
        }
    }

    pub fn project(&self, id: &str) -> Option<&ProjectSummary> {
        self.open_projects
            .iter()
            .chain(&self.recents)
            .find(|p| p.id == id)
    }

    pub fn is_scratch(&self, project_id: &str) -> bool {
        self.scratch_project_ids.contains(project_id)
    }

    /// The General projects' ids, sorted: the current one and any left by an older data path.
    pub fn scratch_project_ids(&self) -> Vec<String> {
        self.scratch_project_ids.iter().cloned().collect()
    }
}

fn array(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn str_field<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// normalizePathForCompare of workspace-history.ts.
pub fn normalized_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    if normalized.len() == 3 && normalized.ends_with(":/") {
        return normalized;
    }
    if normalized.ends_with('/') {
        normalized.pop();
    }
    normalized
}

pub fn same_path(a: &str, b: &str) -> bool {
    normalized_path(a) == normalized_path(b)
}

/// GET /rpc/filesystem/directory.
#[derive(Clone, Debug, PartialEq)]
pub struct DirectoryListing {
    pub path: String,
    pub is_git_repository: bool,
    pub entries: Vec<DirectoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub is_directory: bool,
    #[serde(rename = "is_git_repo", default)]
    pub is_git_repository: bool,
}

impl DirectoryListing {
    /// The parent of `path`, None at the root.
    pub fn parent(path: &str) -> Option<String> {
        if path.is_empty() || path == "/" {
            return None;
        }
        let trimmed = path.strip_suffix('/').unwrap_or(path);
        let slash = trimmed.rfind('/')?;
        let parent = &trimmed[..slash];
        Some(if parent.is_empty() {
            "/".into()
        } else {
            parent.into()
        })
    }

    /// The path of `name` inside `directory`.
    pub fn child(directory: &str, name: &str) -> String {
        if directory == "/" {
            format!("/{name}")
        } else {
            format!("{directory}/{name}")
        }
    }
}

#[derive(Deserialize)]
struct DirectoryResponse {
    entries: Vec<DirectoryEntry>,
    current_path: String,
    #[serde(default)]
    is_git_repo: bool,
}

/// The preset badge colours of the project colour picker (globals.css --color-project-*).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectBadgeColor {
    Neutral,
    Red,
    Orange,
    Amber,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
}

impl ProjectBadgeColor {
    pub const ALL: [Self; 9] = [
        Self::Neutral,
        Self::Red,
        Self::Orange,
        Self::Amber,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Pink,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Amber => "amber",
            Self::Green => "green",
            Self::Teal => "teal",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Pink => "pink",
        }
    }

    pub fn hex(self) -> u32 {
        match self {
            Self::Neutral => 0x8B919C,
            Self::Red => 0xD25C55,
            Self::Orange => 0xD2793A,
            Self::Amber => 0xC99E38,
            Self::Green => 0x5AA860,
            Self::Teal => 0x45A49B,
            Self::Blue => 0x5B87D6,
            Self::Purple => 0x8A6AD2,
            Self::Pink => 0xCF6D9E,
        }
    }

    /// A stored value (preset name or `#rrggbb`) as an RGB value.
    pub fn resolve(stored: Option<&str>) -> Option<u32> {
        let stored = stored?;
        Self::ALL
            .into_iter()
            .find(|c| c.name() == stored)
            .map(Self::hex)
            .or_else(|| {
                let hex = stored.strip_prefix('#')?;
                (hex.len() == 6)
                    .then(|| u32::from_str_radix(hex, 16).ok())
                    .flatten()
            })
    }
}

/// The active desktop's projects; clones share them.
#[derive(Clone)]
pub struct ProjectsService {
    client: Client,
    ui: UiStateService,
    rows: Arc<watch::Sender<Arc<Vec<ProjectRow>>>>,
}

impl ProjectsService {
    pub fn new(client: Client, ui: UiStateService) -> Self {
        Self {
            client,
            ui,
            rows: Arc::new(watch::channel(Arc::new(Vec::new())).0),
        }
    }

    pub fn rows(&self) -> Arc<Vec<ProjectRow>> {
        self.rows.borrow().clone()
    }

    /// Changes of the project records.
    pub fn changes(&self) -> watch::Receiver<Arc<Vec<ProjectRow>>> {
        self.rows.subscribe()
    }

    /// The projects as the list shows them now.
    pub fn state(&self) -> ProjectsState {
        ProjectsState::derive(&self.ui.snapshot(), &self.rows())
    }

    pub async fn reload(&self) -> Result<(), ApiError> {
        let list: ProjectList = self
            .client
            .json(RawRequest::route(&routes::PROJECTS, &[]))
            .await?;
        self.rows.send_replace(Arc::new(list.projects));
        Ok(())
    }

    /// A project's record, read again from the desktop when it is not known yet.
    pub async fn row(&self, id: &str) -> Result<ProjectRow, ApiError> {
        if let Some(row) = self.rows().iter().find(|r| r.id == id) {
            return Ok(row.clone());
        }
        self.reload().await?;
        self.rows()
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Project was not found."))
    }

    fn update_row(&self, row: ProjectRow) {
        self.rows.send_modify(|rows| {
            let mut next = (**rows).clone();
            match next.iter_mut().find(|r| r.id == row.id) {
                Some(existing) => *existing = row,
                None => next.push(row),
            }
            *rows = Arc::new(next);
        });
    }

    /// The hidden General project that holds scratch chats, created on the
    /// host when it has none yet (use-new-chat.ts).
    pub async fn ensure_scratch_project(&self) -> Result<String, ApiError> {
        if let Some(known) = self.rows().iter().find(|r| r.is_general) {
            return Ok(known.id.clone());
        }
        let envelope: ProjectEnvelope = self
            .client
            .json(RawRequest::route(&routes::PROJECT_GENERAL, &[]))
            .await?;
        let row = envelope.row();
        let id = row.id.clone();
        self.update_row(row);
        Ok(id)
    }

    /// open-workspace.ts: ensure the project, record it as recent, open it as a tab.
    pub async fn open_workspace(
        &self,
        path: &str,
        now: DateTime<Utc>,
    ) -> Result<ProjectSummary, ApiError> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "Choose a folder to open.",
            ));
        }
        let envelope: ProjectEnvelope = self
            .client
            .json(
                RawRequest::route(&routes::PROJECT_ENSURE, &[]).body(&EnsureProjectRequest {
                    name: None,
                    git_repo_path: trimmed.to_owned(),
                }),
            )
            .await?;
        let row = envelope.row();
        self.update_row(row.clone());

        let ui = self.ui.snapshot();
        let mut recents: Vec<Value> = ui
            .value(keys::RECENT_WORKSPACES)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut tabs: Vec<Value> = ui
            .value(keys::OPEN_TABS)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let is_this = |entry: &Value| {
            entry["path"]
                .as_str()
                .is_some_and(|p| same_path(p, trimmed))
        };
        let prior_slug = recents
            .iter()
            .find(|e| is_this(e))
            .and_then(|e| e.get("projectSlug").cloned());
        recents.retain(|e| !is_this(e));
        let slug = match (&row.slug, prior_slug) {
            (Some(slug), _) => Value::from(slug.as_str()),
            (None, Some(previous)) => previous,
            (None, None) => Value::Null,
        };
        recents.insert(
            0,
            json!({
                "path": trimmed,
                "lastOpenedAt": now.timestamp_millis() as f64,
                "projectId": row.id,
                "projectName": row.name,
                "projectSlug": slug,
            }),
        );
        recents.truncate(MAX_RECENT_WORKSPACES);
        let mut changes = vec![(keys::RECENT_WORKSPACES, Some(Value::Array(recents)))];
        if !tabs.iter().any(|tab| tab["id"].as_str() == Some(&row.id)) {
            tabs.push(json!({
                "id": row.id,
                "slug": row.slug,
                "name": row.name,
                "workspacePath": row.git_repo_path,
            }));
            changes.push((keys::OPEN_TABS, Some(Value::Array(tabs))));
        }
        self.ui.write(changes).await?;
        Ok(row.summary())
    }

    pub async fn remove_from_sidebar(&self, project_id: &str) -> Result<(), ApiError> {
        let mut tabs: Vec<Value> = self
            .ui
            .snapshot()
            .value(keys::OPEN_TABS)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        tabs.retain(|tab| tab["id"].as_str() != Some(project_id));
        self.ui
            .write(vec![(keys::OPEN_TABS, Some(Value::Array(tabs)))])
            .await
    }

    /// `null` clears the colour.
    pub async fn set_badge_color(
        &self,
        project_id: &str,
        color: Option<&str>,
    ) -> Result<(), ApiError> {
        let request = RawRequest::route(&routes::PROJECT_BADGE_COLOR, &[project_id]).body(
            &SetProjectBadgeColorRequest {
                badge_color: color.map(str::to_owned),
            },
        );
        let envelope: ProjectEnvelope = self.client.json(request).await?;
        self.update_row(envelope.row());
        Ok(())
    }

    async fn directory(&self, path: Option<&str>) -> Result<DirectoryResponse, ApiError> {
        let mut request = RawRequest::route(&routes::DIRECTORY, &[]);
        if let Some(path) = path {
            request = request.query("path", path);
        }
        // filesystem-client.ts surfaces this title for any failure.
        self.client
            .json(request)
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Failed to load directory"))
    }

    /// Where the folder browser starts: the listing's default (home).
    pub async fn home_directory(&self) -> Result<String, ApiError> {
        Ok(self.directory(None).await?.current_path)
    }

    pub async fn list_directory(&self, path: &str) -> Result<DirectoryListing, ApiError> {
        let response = self.directory(Some(path)).await?;
        Ok(DirectoryListing {
            path: response.current_path,
            is_git_repository: response.is_git_repo,
            entries: response.entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ui_state::tests::{client, reply, router};
    use mobile_link::client::testing::{default_answer, FakeDesk};
    use std::sync::Mutex;

    fn row(id: &str, name: &str, path: &str, general: bool) -> Value {
        json!({"id": id, "slug": null, "name": name, "git_repo_path": path, "badge_color": "red", "is_general": general})
    }

    #[test]
    fn open_tabs_and_recents_come_from_the_ui_state_completed_by_the_records() {
        let ui = UiSnapshot {
            state: Arc::new(
                json!({
                    keys::OPEN_TABS: [
                        {"id": "p1", "name": "stale name", "workspacePath": "/x"},
                        {"id": "gone", "name": "Gone", "workspacePath": "/gone"},
                        {"name": "no id"},
                    ],
                    keys::RECENT_WORKSPACES: [
                        {"path": "/repo/two/", "lastOpenedAt": 2},
                        {"path": "/elsewhere/three", "projectId": "p3"},
                        {"path": "/nothing"},
                        {"path": "/a", "projectId": "a"}, {"path": "/b", "projectId": "b"},
                        {"path": "/c", "projectId": "c"},
                    ],
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
            loaded: true,
        };
        let rows: Vec<ProjectRow> = serde_json::from_value(json!([
            row("p1", "One", "/repo/one", false),
            row("p2", "Two", "/repo/two", false),
            row("g", "General", "/general", true),
        ]))
        .unwrap();
        let state = ProjectsState::derive(&ui, &rows);
        let names =
            |list: &[ProjectSummary]| list.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&state.open_projects), ["One", "Gone"]);
        assert_eq!(state.open_projects[0].badge_color.as_deref(), Some("red"));
        assert_eq!(state.open_projects[1].path, "/gone");
        // The path matches a record; an unknown project keeps its folder name; one with
        // neither is skipped; only five entries are read.
        assert_eq!(names(&state.recents), ["Two", "three", "a", "b"]);
        assert!(state.is_scratch("g"));
        assert!(state.is_loaded);
        assert_eq!(state.project("p2").map(|p| p.id.as_str()), Some("p2"));
    }

    #[test]
    fn paths_and_badges_normalise_as_the_desktop_does() {
        assert!(same_path("/a//b/", "/a/b"));
        assert!(same_path("C:\\x\\", "C:/x"));
        assert_eq!(normalized_path("C:/"), "C:/");
        assert_eq!(DirectoryListing::parent("/a/b"), Some("/a".into()));
        assert_eq!(DirectoryListing::parent("/a"), Some("/".into()));
        assert_eq!(DirectoryListing::parent("/"), None);
        assert_eq!(DirectoryListing::child("/", "x"), "/x");
        assert_eq!(ProjectBadgeColor::resolve(Some("teal")), Some(0x45A49B));
        assert_eq!(ProjectBadgeColor::resolve(Some("#12ab34")), Some(0x12AB34));
        assert_eq!(ProjectBadgeColor::resolve(Some("mauve")), None);
    }

    #[tokio::test(start_paused = true)]
    async fn opening_a_workspace_records_it_as_recent_and_opens_its_tab() {
        let desk = FakeDesk::new();
        let state = Arc::new(Mutex::new(json!({
            keys::RECENT_WORKSPACES: [{"path": "/repo/one", "projectId": "p1", "projectSlug": "one"}],
            keys::OPEN_TABS: [],
        })));
        let ui_state = state.clone();
        desk.answer(move |r| match router(r) {
            Some(("GET", "/rpc/ui-state")) => reply(r, 200, json!({"ui_state": ui_state.lock().unwrap().clone()})),
            Some(("PUT", "/rpc/ui-state")) => {
                let mut state = ui_state.lock().unwrap();
                for (k, v) in r.params["body"].as_object().unwrap() {
                    state[k] = v.clone();
                }
                reply(r, 200, json!({"ui_state": state.clone()}))
            }
            Some(("POST", "/rpc/projects/ensure")) => reply(
                r,
                200,
                json!({"project": {"id": "p1", "slug": null, "name": "One", "git_repo_path": "/repo/one"}, "is_general": false}),
            ),
            Some(("POST", "/rpc/projects/general")) => reply(
                r,
                200,
                json!({"project": {"id": "g", "name": "General", "git_repo_path": "/g"}, "is_general": true}),
            ),
            Some(("GET", "/rpc/filesystem/directory")) => match r.params["query"]["path"].as_str() {
                None => reply(r, 200, json!({"entries": [], "current_path": "/Users/me", "is_git_repo": false})),
                Some("/Users/me") => reply(r, 200, json!({"entries": [{"name": "repo", "is_directory": true, "is_git_repo": true}], "current_path": "/Users/me", "is_git_repo": false})),
                Some(_) => reply(r, 403, json!({"message": "denied"})),
            },
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let ui = UiStateService::new(client.clone());
        ui.reload().await.unwrap();
        let projects = ProjectsService::new(client, ui.clone());
        let now = DateTime::from_timestamp_millis(1_765_000_000_000).unwrap();
        let opened = projects.open_workspace(" /repo/one/ ", now).await.unwrap();
        assert_eq!(opened.name, "One");
        let saved = state.lock().unwrap().clone();
        assert_eq!(saved[keys::RECENT_WORKSPACES].as_array().unwrap().len(), 1);
        assert_eq!(saved[keys::RECENT_WORKSPACES][0]["projectSlug"], "one");
        assert_eq!(
            saved[keys::RECENT_WORKSPACES][0]["lastOpenedAt"],
            1_765_000_000_000.0
        );
        assert_eq!(saved[keys::OPEN_TABS][0]["id"], "p1");
        assert_eq!(projects.state().open_projects[0].name, "One");

        projects.remove_from_sidebar("p1").await.unwrap();
        assert!(projects.state().open_projects.is_empty());

        assert_eq!(projects.ensure_scratch_project().await.unwrap(), "g");
        assert_eq!(projects.ensure_scratch_project().await.unwrap(), "g");
        assert_eq!(
            desk.received("request")
                .iter()
                .filter(|r| r.params["path"] == "/rpc/projects/general")
                .count(),
            1
        );

        assert_eq!(projects.home_directory().await.unwrap(), "/Users/me");
        let listing = projects.list_directory("/Users/me").await.unwrap();
        assert!(listing.entries[0].is_git_repository);
        let error = projects.list_directory("/root").await.unwrap_err();
        assert_eq!(error.message, "Failed to load directory");
    }
}
