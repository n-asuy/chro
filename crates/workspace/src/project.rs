//! A project is a repository root the workspace operates on, with the
//! worktree of it that is selected.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::{ChatSessionId, ProjectId};

/// Which worktree of a project is selected.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Worktree {
    /// The primary checkout.
    MainRepo,
    /// An agent's isolated worktree, by branch name.
    Branch(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectState {
    pub project_id: ProjectId,
    #[serde(default)]
    pub server_project_id: Option<server_contract::ProjectId>,
    pub root: PathBuf,
    pub worktree: Worktree,
    pub chat_sessions: Vec<ChatSessionId>,
}

impl ProjectState {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            project_id: ProjectId::new(),
            server_project_id: None,
            root: root.into(),
            worktree: Worktree::MainRepo,
            chat_sessions: Vec::new(),
        }
    }

    pub fn from_server(
        server_project_id: server_contract::ProjectId,
        root: impl Into<PathBuf>,
    ) -> Self {
        let mut project = Self::new(root);
        project.server_project_id = Some(server_project_id);
        project
    }
}
