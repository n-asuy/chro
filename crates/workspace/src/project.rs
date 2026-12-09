//! A project is a repository root the workspace operates on. Its worktree
//! selection drives watcher and file-index attachment.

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

/// The subtree the file index should cover for a project.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct FileIndexSelection {
    pub root: PathBuf,
    pub worktree: Worktree,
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

    pub fn selection(&self) -> FileIndexSelection {
        FileIndexSelection {
            root: self.root.clone(),
            worktree: self.worktree.clone(),
        }
    }
}
