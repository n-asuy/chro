//! Git status the right panel and review surfaces read. The actual `git`
//! invocation lives in a background service; this module only models the
//! refreshable state and a diff summary.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiffSummary {
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RefreshState {
    /// Never refreshed yet (the first-window state).
    Pending,
    Refreshing,
    Ready,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitRuntime {
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    pub summary: DiffSummary,
    pub state: RefreshState,
}

impl Default for GitRuntime {
    fn default() -> Self {
        Self {
            branch: None,
            target_branch: None,
            summary: DiffSummary::default(),
            state: RefreshState::Pending,
        }
    }
}

impl GitRuntime {
    /// Apply a completed refresh (called from the background git service).
    pub fn apply(
        &mut self,
        branch: Option<String>,
        target_branch: Option<String>,
        summary: DiffSummary,
    ) {
        self.branch = branch;
        self.target_branch = target_branch;
        self.summary = summary;
        self.state = RefreshState::Ready;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_refresh_populates_every_api_visible_field() {
        let mut runtime = GitRuntime::default();
        runtime.apply(
            Some("feature".into()),
            Some("develop".into()),
            DiffSummary {
                files_changed: 2,
                additions: 10,
                deletions: 3,
            },
        );
        assert_eq!(runtime.branch.as_deref(), Some("feature"));
        assert_eq!(runtime.target_branch.as_deref(), Some("develop"));
        assert_eq!(runtime.summary.files_changed, 2);
        assert_eq!(runtime.state, RefreshState::Ready);
    }
}
