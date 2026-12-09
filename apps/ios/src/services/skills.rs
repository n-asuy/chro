//! The Skills screen (SwiftUI app: ChroServices `SkillsService`, ChroDomain
//! `SkillCatalog`; skills/skills-panel.tsx).
use super::checkout::PanelCalls;
use super::Client;
use crate::api::ApiError;
use mobile_link::client::HttpMethod;
use serde_json::Value;
use server_contract::{SkillSource, SkillSummary};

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
            .json(HttpMethod::Get, &["rpc", "projects", project_id], &[], None)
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
        let query: Vec<(&str, &str)> = path.map(|p| ("workspace_path", p)).into_iter().collect();
        // Entries with a source this build does not know are left out rather than mislabelled.
        let envelope: Value = self
            .calls
            .json(HttpMethod::Get, &["rpc", "skills"], &query, None)
            .await?;
        Ok(envelope["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|skill| serde_json::from_value(skill.clone()).ok())
            .collect())
    }

    /// `GET /rpc/preferences` → `show_hidden_entries`.
    pub async fn shows_hidden_entries(&self) -> Result<bool, ApiError> {
        let preferences: Value = self
            .calls
            .json(HttpMethod::Get, &["rpc", "preferences"], &[], None)
            .await?;
        Ok(preferences["preferences"]["show_hidden_entries"]
            .as_bool()
            .unwrap_or(false))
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
