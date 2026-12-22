use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListSkillsQuery {
    pub workspace_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    WorkspaceClaude,
    WorkspaceAgents,
    WorkspaceChro,
    UserClaude,
    UserAgents,
    UserCodex,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub source_label: String,
    pub source_path: String,
    pub base_dir: String,
    pub abs_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillsEnvelope {
    pub skills: Vec<SkillSummary>,
}

/// `GET /rpc/projects/:project_id/skill?id=`: which registered skill to read.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillDocumentQuery {
    pub id: String,
}

/// A registered skill's `SKILL.md`, for reading.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillDocument {
    pub summary: SkillSummary,
    /// The instructions below the frontmatter.
    pub body: String,
    /// The file is longer than the body shown.
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillDocumentEnvelope {
    pub skill: SkillDocument,
}
