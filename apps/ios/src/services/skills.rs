//! The Skills screen (skills/skills-panel.tsx).
use super::checkout::PanelCalls;
use super::Client;
use crate::api::ApiError;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde_json::Value;
use server_contract::{SkillDocument, SkillDocumentEnvelope, SkillSource, SkillSummary};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Whether a skill lives in the workspace or the user's home.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillScope {
    Workspace,
    User,
}

impl SkillScope {
    pub const ALL: [Self; 2] = [Self::Workspace, Self::User];

    pub fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace",
            Self::User => "User",
        }
    }
}

/// The agent ecosystem a skill targets, collapsed from the six sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillProvider {
    Claude,
    Codex,
    Agents,
}

impl SkillProvider {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agents];

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Agents => "Agent Skills",
        }
    }
}

pub fn scope(skill: &SkillSummary) -> SkillScope {
    match skill.source {
        SkillSource::WorkspaceClaude
        | SkillSource::WorkspaceAgents
        | SkillSource::WorkspaceChro => SkillScope::Workspace,
        SkillSource::UserClaude | SkillSource::UserAgents | SkillSource::UserCodex => {
            SkillScope::User
        }
    }
}

pub fn provider(skill: &SkillSummary) -> SkillProvider {
    match skill.source {
        SkillSource::WorkspaceClaude | SkillSource::UserClaude => SkillProvider::Claude,
        SkillSource::UserCodex => SkillProvider::Codex,
        SkillSource::WorkspaceAgents | SkillSource::UserAgents | SkillSource::WorkspaceChro => {
            SkillProvider::Agents
        }
    }
}

/// The search and segmented filters; `None` means "All".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillFilter {
    pub query: String,
    pub scope: Option<SkillScope>,
    pub provider: Option<SkillProvider>,
}

impl SkillFilter {
    pub fn apply<'a>(&self, skills: &'a [SkillSummary]) -> Vec<&'a SkillSummary> {
        let needle = self.query.trim().to_lowercase();
        skills
            .iter()
            .filter(|skill| self.scope.is_none_or(|s| scope(skill) == s))
            .filter(|skill| self.provider.is_none_or(|p| provider(skill) == p))
            .filter(|skill| {
                needle.is_empty()
                    || [&skill.name, &skill.description, &skill.source_path]
                        .iter()
                        .any(|field| field.to_lowercase().contains(&needle))
            })
            .collect()
    }
}

/// The segment counts of the listed skills.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub workspace: usize,
    pub user: usize,
    pub providers: Vec<(SkillProvider, usize)>,
}

impl Counts {
    pub fn new(skills: &[SkillSummary]) -> Self {
        let workspace = skills
            .iter()
            .filter(|s| scope(s) == SkillScope::Workspace)
            .count();
        Self {
            workspace,
            user: skills.len() - workspace,
            // Only providers that are present get a chip, in the desktop's order.
            providers: SkillProvider::ALL
                .into_iter()
                .map(|p| (p, skills.iter().filter(|s| provider(s) == p).count()))
                .filter(|(_, n)| *n > 0)
                .collect(),
        }
    }

    pub fn scope(&self, scope: SkillScope) -> usize {
        match scope {
            SkillScope::Workspace => self.workspace,
            SkillScope::User => self.user,
        }
    }
}

fn trimmed(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_owned()
}

/// The file tree's `/`-rooted path of a directory under the workspace.
pub fn tree_path(abs_dir: &str, workspace_path: Option<&str>) -> Option<String> {
    let root = trimmed(workspace_path?);
    let dir = trimmed(abs_dir);
    if dir == root {
        return Some("/".into());
    }
    let relative = dir
        .strip_prefix(&format!("{root}/"))?
        .trim_start_matches('/');
    Some(format!("/{relative}"))
}

/// Where a card's tap reveals the skill in the file tree. `None` for user
/// skills and for skills under a dot-folder while hidden entries are not
/// shown (the desktop then opens the folder on disk, which the phone cannot).
pub fn reveal_path(
    skill: &SkillSummary,
    workspace_path: Option<&str>,
    shows_hidden: bool,
) -> Option<String> {
    if scope(skill) != SkillScope::Workspace {
        return None;
    }
    let path = tree_path(&skill.abs_dir, workspace_path)?;
    if shows_hidden || !path.split('/').any(|s| s.starts_with('.')) {
        Some(path)
    } else {
        None
    }
}

#[derive(Clone)]
pub struct SkillsService {
    calls: PanelCalls,
}

impl SkillsService {
    pub fn new(calls: PanelCalls) -> Self {
        Self { calls }
    }

    pub fn client(&self) -> &Client {
        self.calls.client()
    }

    /// The project's checkout path (where its workspace skills live).
    pub async fn workspace_path(&self, project_id: &str) -> Result<Option<String>, ApiError> {
        let project: Value = self
            .calls
            .json(RawRequest::route(&routes::PROJECT, &[project_id]))
            .await?;
        Ok(project["project"]["git_repo_path"]
            .as_str()
            .map(str::to_owned))
    }

    /// `GET /rpc/skills?workspace_path=`: the workspace's skills and the user's.
    pub async fn skills(
        &self,
        workspace_path: Option<&str>,
    ) -> Result<Vec<SkillSummary>, ApiError> {
        let path = workspace_path.map(str::trim).filter(|p| !p.is_empty());
        let mut request = RawRequest::route(&routes::SKILLS, &[]);
        if let Some(path) = path {
            request = request.query("workspace_path", path);
        }
        // Entries with a source this build does not know are left out rather than mislabelled.
        let envelope: Value = self.calls.json(request).await?;
        Ok(envelope["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|skill| serde_json::from_value(skill.clone()).ok())
            .collect())
    }

    /// `GET /rpc/projects/:project_id/skills/readable`: the skills a reader
    /// may open for the project. Entries with a source this build does not
    /// know are left out.
    pub async fn readable(&self, project_id: &str) -> Result<Vec<SkillSummary>, ApiError> {
        let envelope: Value = self
            .calls
            .json(RawRequest::route(&routes::SKILLS_READABLE, &[project_id]))
            .await?;
        Ok(envelope["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|skill| serde_json::from_value(skill.clone()).ok())
            .collect())
    }

    /// `GET /rpc/projects/:project_id/skill?id=`: a registered skill's
    /// instructions. A desktop without the route refuses it as `forbidden`.
    pub async fn document(&self, project_id: &str, id: &str) -> Result<SkillDocument, ApiError> {
        let envelope: SkillDocumentEnvelope = self
            .calls
            .json(RawRequest::route(&routes::SKILL_DOCUMENT, &[project_id]).query("id", id))
            .await?;
        Ok(envelope.skill)
    }

    /// `GET /rpc/preferences` → `show_hidden_entries`.
    pub async fn shows_hidden_entries(&self) -> Result<bool, ApiError> {
        let preferences: Value = self
            .calls
            .json(RawRequest::route(&routes::PREFERENCES, &[]))
            .await?;
        Ok(preferences["preferences"]["show_hidden_entries"]
            .as_bool()
            .unwrap_or(false))
    }
}

/// The display spellings of a skill's `SKILL.md`: its absolute path (both
/// macOS spellings of `/tmp` and `/var`) and, for a skill whose path is shown
/// relative to the home folder, `~/` and that path.
fn spellings(skill: &SkillSummary) -> Vec<String> {
    let file = format!("{}/SKILL.md", trimmed(&skill.abs_dir));
    let mut spellings = vec![file.clone()];
    for (short, long) in [("/tmp/", "/private/tmp/"), ("/var/", "/private/var/")] {
        if let Some(rest) = file.strip_prefix(long) {
            spellings.push(format!("{short}{rest}"));
        } else if let Some(rest) = file.strip_prefix(short) {
            spellings.push(format!("{long}{rest}"));
        }
    }
    if scope(skill) == SkillScope::User && !skill.source_path.starts_with('/') {
        spellings.push(format!("~/{}", trimmed(&skill.source_path)));
    }
    spellings
}

/// The registered skill whose `SKILL.md` a prompt's text names exactly
/// (`~/.agents/skills/demo-review/SKILL.md`, its absolute path, optionally
/// with a line). Only an exact spelling counts; names that match several
/// packages match none.
pub fn skill_for_path<'a>(text: &str, skills: &'a [SkillSummary]) -> Option<&'a SkillSummary> {
    if !names_skill_file(text) {
        return None;
    }
    let text = text.trim().replace('\\', "/");
    let path = strip_position(&text);
    let mut found = skills
        .iter()
        .filter(|skill| spellings(skill).iter().any(|s| s == path));
    let first = found.next()?;
    // A workspace that is the home folder lists one package twice.
    found
        .all(|other| other.abs_dir == first.abs_dir)
        .then_some(first)
}

/// Whether `text` is shaped like a skill's `SKILL.md`: only then are the
/// skills listed to tell whether it is one.
pub fn names_skill_file(text: &str) -> bool {
    let text = text.trim().replace('\\', "/");
    strip_position(&text).ends_with("/SKILL.md")
}

/// `path:12` or `path:12:3` without the position.
fn strip_position(text: &str) -> &str {
    let mut path = text;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                path = head
            }
            _ => break,
        }
    }
    path
}

/// The registered skill a prompt's skill pill names: its id, else (a pill
/// written before the desktop answered carries the name as its id) the one
/// skill of that name. Two skills of one name match neither.
pub fn skill_for_pill<'a>(
    id: &str,
    name: &str,
    skills: &'a [SkillSummary],
) -> Option<&'a SkillSummary> {
    if let Some(skill) = skills.iter().find(|skill| skill.id == id) {
        return Some(skill);
    }
    // A stale explicit id must not silently open another package of the
    // same name. Only optimistic prompts use the name itself as the id.
    if id != name {
        return None;
    }
    let mut named = skills.iter().filter(|skill| skill.name == name);
    let only = named.next()?;
    named.next().is_none().then_some(only)
}

/// How a skill is told apart in a prompt: its package folder and file
/// (`demo-review/SKILL.md`).
pub fn package_label(skill: &SkillSummary) -> String {
    let dir = trimmed(&skill.abs_dir);
    let package = dir.rsplit('/').next().unwrap_or(&dir);
    format!("{package}/SKILL.md")
}

enum CatalogState {
    Unasked,
    Asking,
    Known(Arc<Vec<SkillSummary>>),
    /// The ask failed this many times in a row.
    Failed(u32, Instant),
}

/// The skills a conversation's prompts may open: the desktop's readable set
/// (its listed skills and the user's linked packages, apart from what the
/// composer lists), asked once and only when a prompt names a skill.
/// Summaries only; a skill's instructions are read when it is opened.
#[derive(Clone)]
pub struct SkillCatalog {
    service: SkillsService,
    project_id: String,
    state: Arc<Mutex<CatalogState>>,
}

impl SkillCatalog {
    pub fn new(service: SkillsService, project_id: String) -> Self {
        Self {
            service,
            project_id,
            state: Arc::new(Mutex::new(CatalogState::Unasked)),
        }
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// The listed skills, once known.
    pub fn skills(&self) -> Option<Arc<Vec<SkillSummary>>> {
        match &*self.state.lock().unwrap() {
            CatalogState::Known(skills) => Some(skills.clone()),
            _ => None,
        }
    }

    /// Lists the skills unless they are known or being listed (a failed list
    /// is asked again after a growing delay); resolves when they are in.
    pub fn load(&self) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        let failures = {
            let mut state = self.state.lock().unwrap();
            let previous = match &*state {
                CatalogState::Unasked => 0,
                CatalogState::Failed(failures, at) => {
                    if at.elapsed() < crate::services::conversation::links::retry_delay(*failures) {
                        return None;
                    }
                    *failures
                }
                CatalogState::Asking | CatalogState::Known(_) => return None,
            };
            *state = CatalogState::Asking;
            previous
        };
        let this = self.clone();
        let task = self.service.client().runtime().spawn(async move {
            let listed = this.service.readable(&this.project_id).await;
            let mut state = this.state.lock().unwrap();
            *state = match listed {
                Ok(skills) => CatalogState::Known(Arc::new(skills)),
                // A desktop without the reader opens no skill: nothing to ask again.
                Err(error) if error.code.as_str() == "forbidden" => {
                    CatalogState::Known(Arc::new(Vec::new()))
                }
                Err(_) => CatalogState::Failed(failures.saturating_add(1), Instant::now()),
            };
        });
        Some(async move {
            task.await.ok();
        })
    }

    /// The skill's instructions, read now.
    pub async fn document(&self, id: &str) -> Result<SkillDocument, ApiError> {
        self.service.document(&self.project_id, id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::testing::*;
    use serde_json::json;

    fn skill(name: &str, source: &str, abs_dir: &str) -> Value {
        json!({"id": name, "name": name, "description": format!("{name} does things"), "source": source,
            "source_label": "", "source_path": format!("{abs_dir}/SKILL.md"), "base_dir": abs_dir, "abs_dir": abs_dir})
    }

    fn summary(
        id: &str,
        name: &str,
        source: &str,
        abs_dir: &str,
        source_path: &str,
    ) -> SkillSummary {
        serde_json::from_value(
            json!({"id": id, "name": name, "description": "", "source": source,
            "source_label": "", "source_path": source_path, "base_dir": "", "abs_dir": abs_dir}),
        )
        .unwrap()
    }

    fn registered() -> Vec<SkillSummary> {
        vec![
            summary(
                "workspace:.claude/skills:demo-review",
                "demo-review",
                "workspace_claude",
                "/repo/.claude/skills/demo-review",
                ".claude/skills/demo-review/SKILL.md",
            ),
            summary(
                "user:.agents/skills:demo-review",
                "demo-review",
                "user_agents",
                "/Users/me/.agents/skills/demo-review",
                ".agents/skills/demo-review/SKILL.md",
            ),
            summary(
                "user:.agents/skills:設計レビュー",
                "設計レビュー",
                "user_agents",
                "/Users/me/.agents/skills/設計レビュー",
                ".agents/skills/設計レビュー/SKILL.md",
            ),
            summary(
                "user:.codex/skills:tmp-skill",
                "tmp-skill",
                "user_codex",
                "/private/tmp/codex/skills/tmp-skill",
                "/private/tmp/codex/skills/tmp-skill/SKILL.md",
            ),
        ]
    }

    #[test]
    fn a_prompt_path_names_a_skill_only_by_an_exact_registered_spelling() {
        let skills = registered();
        let id = |text: &str| skill_for_path(text, &skills).map(|s| s.id.as_str());
        assert_eq!(
            id("~/.agents/skills/demo-review/SKILL.md"),
            Some("user:.agents/skills:demo-review")
        );
        assert_eq!(
            id("/Users/me/.agents/skills/demo-review/SKILL.md:12"),
            Some("user:.agents/skills:demo-review")
        );
        assert_eq!(
            id("/repo/.claude/skills/demo-review/SKILL.md"),
            Some("workspace:.claude/skills:demo-review")
        );
        assert_eq!(
            id("~/.agents/skills/設計レビュー/SKILL.md"),
            Some("user:.agents/skills:設計レビュー")
        );
        assert_eq!(
            id("/tmp/codex/skills/tmp-skill/SKILL.md"),
            Some("user:.codex/skills:tmp-skill")
        );
        for text in [
            // A workspace path is the checkout's file, opened as a file.
            ".claude/skills/demo-review/SKILL.md",
            "demo-review/SKILL.md",
            "SKILL.md",
            "~/.agents/skills/demo-review/../demo-review/SKILL.md",
            "~/.agents/skills/missing/SKILL.md",
            "~/.agents/skills/demo-review/README.md",
            "~/.ssh/id_rsa",
            "~/.agents/skills/demo-review",
        ] {
            assert_eq!(id(text), None, "{text}");
        }
    }

    #[test]
    fn a_pill_names_its_id_or_the_only_skill_of_its_name() {
        let skills = registered();
        let pill = |id: &str, name: &str| skill_for_pill(id, name, &skills).map(|s| s.id.as_str());
        assert_eq!(
            pill("user:.agents/skills:demo-review", "demo-review"),
            Some("user:.agents/skills:demo-review")
        );
        assert_eq!(
            pill("設計レビュー", "設計レビュー"),
            Some("user:.agents/skills:設計レビュー")
        );
        assert_eq!(
            pill("demo-review", "demo-review"),
            None,
            "two skills share the name"
        );
        assert_eq!(pill("gone", "gone"), None);
        assert_eq!(
            pill("workspace:.claude/skills:removed", "設計レビュー"),
            None
        );
        assert_eq!(package_label(&skills[1]), "demo-review/SKILL.md");
        assert_eq!(package_label(&skills[2]), "設計レビュー/SKILL.md");
    }

    #[tokio::test(start_paused = true)]
    async fn the_catalog_lists_once_and_documents_are_read_on_request() {
        let listed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let documents = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (l, d) = (listed.clone(), documents.clone());
        let desk = desk(
            move |_, path, query, _| match path {
                "/rpc/projects/p1/skills/readable" => {
                    l.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    reply(
                        200,
                        json!({"skills": [skill("demo", "user_agents", "/h/.agents/skills/demo")]}),
                    )
                }
                "/rpc/projects/p1/skill" => {
                    d.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    match query["id"].as_str() {
                        Some("demo") => reply(
                            200,
                            json!({"skill": {
                            "summary": skill("demo", "user_agents", "/h/.agents/skills/demo"),
                            "body": "# Demo", "truncated": false}}),
                        ),
                        _ => reply(404, json!({"message": "not found"})),
                    }
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let service = SkillsService::new(PanelCalls::new(client(&desk)));
        let catalog = SkillCatalog::new(service.clone(), "p1".into());
        assert!(catalog.skills().is_none());
        catalog.load().unwrap().await;
        assert!(
            catalog.load().is_none(),
            "known skills are not listed again"
        );
        assert_eq!(catalog.skills().unwrap()[0].id, "demo");
        assert_eq!(
            documents.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no body before a tap"
        );
        assert_eq!(catalog.document("demo").await.unwrap().body, "# Demo");
        assert!(catalog
            .document("other")
            .await
            .unwrap_err()
            .is(server_contract::operator::ErrorCode::NotFound));
        assert_eq!(listed.load(std::sync::atomic::Ordering::SeqCst), 1);
        service.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn a_desktop_without_the_reader_opens_no_skill_and_is_not_asked_again() {
        // The device gate refuses a route the desktop does not list as an RPC error.
        let desk = mobile_link::client::testing::FakeDesk::new();
        desk.answer(|r| match r.method.as_str() {
            "request" => vec![mobile_link::client::testing::err(
                &r.id,
                "forbidden",
                "this endpoint is not available to paired devices",
            )],
            _ => mobile_link::client::testing::default_answer(r),
        });
        let service = SkillsService::new(PanelCalls::new(client(&desk)));
        let catalog = SkillCatalog::new(service.clone(), "p1".into());
        catalog.load().unwrap().await;
        assert_eq!(catalog.skills().map(|s| s.len()), Some(0));
        assert!(catalog.load().is_none());
        service.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn skills_filter_count_and_reveal() {
        let desk = desk(
            |_, path, query, _| match path {
                "/rpc/skills" => {
                    assert_eq!(query["workspace_path"], "/repo");
                    reply(
                        200,
                        json!({"skills": [
                            skill("deploy", "workspace_claude", "/repo/.claude/skills/deploy"),
                            skill("lint", "workspace_agents", "/repo/skills/lint"),
                            skill("notes", "user_codex", "/home/u/.codex/skills/notes"),
                            skill("future", "workspace_future", "/repo/x"),
                        ]}),
                    )
                }
                "/rpc/preferences" => reply(
                    200,
                    json!({"preferences": {"language": "en", "show_hidden_entries": false}}),
                ),
                _ => None,
            },
            |_, _| vec![],
        );
        let service = SkillsService::new(PanelCalls::new(client(&desk)));
        let skills = service.skills(Some("/repo")).await.unwrap();
        assert_eq!(skills.len(), 3, "an unknown source is left out");
        let counts = Counts::new(&skills);
        assert_eq!((counts.workspace, counts.user), (2, 1));
        assert_eq!(
            counts.providers,
            [
                (SkillProvider::Claude, 1),
                (SkillProvider::Codex, 1),
                (SkillProvider::Agents, 1)
            ]
        );
        let filter = SkillFilter {
            query: "LINT".into(),
            ..Default::default()
        };
        assert_eq!(filter.apply(&skills).len(), 1);
        assert!(!service.shows_hidden_entries().await.unwrap());
        assert_eq!(reveal_path(&skills[0], Some("/repo/"), false), None);
        assert_eq!(
            reveal_path(&skills[0], Some("/repo"), true).as_deref(),
            Some("/.claude/skills/deploy")
        );
        assert_eq!(
            reveal_path(&skills[1], Some("/repo"), false).as_deref(),
            Some("/skills/lint")
        );
        assert_eq!(reveal_path(&skills[2], Some("/repo"), true), None);
        service.client().link().stop();
    }
}
