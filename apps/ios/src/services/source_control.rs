//! Source Control of a checkout and the integration verbs and diff of a
//! session's run (SwiftUI app: ChroServices `SourceControlService`, ChroDomain
//! `IntegrationRules`, `GitErrorMessage`, `ChangeFileTree`).
//!
//! | call | endpoint |
//! |---|---|
//! | `status` | `GET …/git/status` |
//! | `changes` | `GET …/git/diff?base=` (no base: uncommitted only) |
//! | `stage` / `unstage` | `POST …/git/stage` / `…/git/unstage` `{paths}` |
//! | `commit` | `POST …/git/commit` `{message}` |
//! | `push` / `pull` | `POST …/git/push` / `…/git/pull` |
//! | `discard_all` / `discard` | `POST …/git/discard` / `…/git/discard-files` `{paths}` |
//! | `branch_status` | `GET /rpc/task-runs/:id/branch-status` |
//! | `rebase` / `merge` | `POST /rpc/task-runs/:id/rebase` / `…/merge` |
//! | `run_diff` | subscribe `/rpc/task-runs/:id/diff` (first snapshot) |
//! | `file_data` | `GET …/binary-file?relative_path=` |
//! | `updates` | subscribe `…/repo-events` |
use super::checkout::{decode_diff, CheckoutScope, FileChange, PanelCalls};
use super::Client;
use crate::api::ApiError;
use mobile_link::client::HttpMethod;
use serde::Deserialize;
use serde_json::{json, Value};
use server_contract::{FileChangeStatus, GitStatusResponse};
use tokio::sync::mpsc;

/// A file's change kind in `git status`, as the rows draw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
}

impl From<FileChangeStatus> for GitFileStatus {
    fn from(status: FileChangeStatus) -> Self {
        match status {
            FileChangeStatus::Added => Self::Added,
            FileChangeStatus::Modified => Self::Modified,
            FileChangeStatus::Deleted => Self::Deleted,
            FileChangeStatus::Renamed => Self::Renamed,
            FileChangeStatus::Copied => Self::Copied,
            FileChangeStatus::TypeChange => Self::TypeChange,
        }
    }
}

impl From<&server_contract::DiffChangeKind> for GitFileStatus {
    /// A diff entry's status (`permission_change` reads as a type change).
    fn from(kind: &server_contract::DiffChangeKind) -> Self {
        use server_contract::DiffChangeKind as Kind;
        match kind {
            Kind::Added => Self::Added,
            Kind::Deleted => Self::Deleted,
            Kind::Modified => Self::Modified,
            Kind::Renamed => Self::Renamed,
            Kind::Copied => Self::Copied,
            Kind::PermissionChange => Self::TypeChange,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitFileEntry {
    pub path: String,
    pub status: GitFileStatus,
}

/// `GET …/git/status`: the working tree against HEAD and the branch against
/// its upstream (Push/Pull counts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatusSnapshot {
    pub staged: Vec<GitFileEntry>,
    pub modified: Vec<GitFileEntry>,
    pub untracked: Vec<String>,
    /// `None` while detached (mid-rebase) or unknown.
    pub current_branch: Option<String>,
    pub commits_ahead: usize,
    pub commits_behind: usize,
}

impl From<GitStatusResponse> for GitStatusSnapshot {
    fn from(response: GitStatusResponse) -> Self {
        let entries = |list: Vec<server_contract::FileChange>| {
            list.into_iter()
                .map(|e| GitFileEntry {
                    path: e.path,
                    status: e.status.into(),
                })
                .collect()
        };
        Self {
            staged: entries(response.status.staged),
            modified: entries(response.status.modified),
            untracked: response.status.untracked,
            current_branch: response.current_branch,
            commits_ahead: response.commits_ahead,
            commits_behind: response.commits_behind,
        }
    }
}

/// `GET /rpc/task-runs/:id/branch-status`: the run's branch against its target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchStatus {
    pub commits_ahead: Option<usize>,
    pub commits_behind: Option<usize>,
    pub has_changes_to_merge: Option<bool>,
    pub target_branch: Option<String>,
    pub is_rebase_in_progress: bool,
    pub conflicted_files: Vec<String>,
    pub merge_count: usize,
}

/// The Rebase onto / Merge into buttons (source-control-panel.tsx). They stay
/// visible in a worktree scope; each says why it is inert instead of hiding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IntegrationState {
    pub target_branch: Option<String>,
    pub commits_ahead: usize,
    pub commits_behind: usize,
    /// Whether merging would change the target; `None` while unknown, which does not block Merge.
    pub has_changes_to_merge: Option<bool>,
    pub conflicted_file_count: usize,
    pub is_rebase_in_progress: bool,
    pub is_rebasing: bool,
    pub is_merging: bool,
    pub did_merge: bool,
}

impl IntegrationState {
    /// A half-finished history rewrite makes integration unsafe.
    pub fn is_blocked(&self) -> bool {
        self.conflicted_file_count > 0 || self.is_rebase_in_progress
    }

    fn base(&self) -> &str {
        self.target_branch.as_deref().unwrap_or("base")
    }

    fn lands_nothing(&self) -> bool {
        self.commits_ahead > 0 && self.has_changes_to_merge == Some(false)
    }

    fn has_work_to_land(&self) -> bool {
        self.commits_ahead > 0 && !self.lands_nothing()
    }

    pub fn can_rebase(&self) -> bool {
        self.target_branch.is_some()
            && !self.is_blocked()
            && !self.is_rebasing
            && self.commits_behind > 0
    }

    pub fn can_merge(&self) -> bool {
        self.target_branch.is_some()
            && !self.is_blocked()
            && !self.is_merging
            && self.has_work_to_land()
    }

    pub fn rebase_label(&self) -> String {
        if self.is_rebasing {
            "Rebasing…".into()
        } else {
            format!("Rebase onto {}", self.base())
        }
    }

    pub fn merge_label(&self) -> String {
        if self.is_merging {
            "Merging…".into()
        } else if self.did_merge {
            "Merged".into()
        } else {
            format!("Merge into {}", self.base())
        }
    }

    pub fn rebase_badge(&self) -> Option<String> {
        (self.commits_behind > 0).then(|| format!("{} behind", self.commits_behind))
    }

    pub fn merge_badge(&self) -> Option<String> {
        self.has_work_to_land()
            .then(|| format!("{} ahead", self.commits_ahead))
    }

    pub fn rebase_hint(&self) -> String {
        if self.is_blocked() {
            return "Resolve the in-progress rebase first".into();
        }
        if self.target_branch.is_none() {
            return "Waiting for the run's target branch".into();
        }
        if self.commits_behind == 0 {
            format!("Already up to date with {}", self.base())
        } else {
            format!("Replay this branch on top of {}", self.base())
        }
    }

    pub fn merge_hint(&self) -> String {
        if self.is_blocked() {
            return "Resolve the in-progress rebase first".into();
        }
        if self.target_branch.is_none() {
            return "Waiting for the run's target branch".into();
        }
        if self.commits_ahead == 0 {
            return "No commits to merge yet".into();
        }
        if self.lands_nothing() {
            return format!("These commits add no changes to {}", self.base());
        }
        if self.commits_behind > 0 {
            format!(
                "Replay this branch on top of {}, then merge it",
                self.base()
            )
        } else {
            format!("Merge this branch into {}", self.base())
        }
    }

    pub fn blocked_notice(&self) -> Option<String> {
        if self.conflicted_file_count > 0 {
            let files = if self.conflicted_file_count == 1 {
                "file"
            } else {
                "files"
            };
            return Some(format!(
                "Resolve {} conflicted {files} to continue",
                self.conflicted_file_count
            ));
        }
        self.is_rebase_in_progress
            .then(|| "Finish the in-progress rebase to continue".into())
    }
}

/// The verb that failed, named only when the error carries nothing quotable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitVerb {
    Status,
    Stage,
    Unstage,
    Commit,
    Push,
    Pull,
    Discard,
    DiscardFiles,
    Rebase,
    Merge,
    Abort,
}

impl GitVerb {
    fn fallback(self) -> &'static str {
        match self {
            Self::Status => "Failed to load Git status.",
            Self::Stage => "Failed to stage files.",
            Self::Unstage => "Failed to unstage files.",
            Self::Commit => "Failed to commit.",
            Self::Push => "Failed to push.",
            Self::Pull => "Failed to pull.",
            Self::Discard => "Failed to discard changes.",
            Self::DiscardFiles => "Failed to discard selected files.",
            Self::Rebase => "Rebase failed.",
            Self::Merge => "Failed to merge changes.",
            Self::Abort => "Failed to abort.",
        }
    }
}

const PUSH_REJECT_HINTS: [&str; 5] = [
    "fetch first",
    "non-fast-forward",
    "remote contains work",
    "failed to push some refs",
    "rejected",
];

const RULES: [(&[&str], &str); 12] = [
    (&["authentication failed", "could not read username"], "Authentication failed. Check your credentials."),
    (&["permission denied", "publickey"], "Permission denied. Check your SSH key or access."),
    (&["repository not found"], "Repository not found. Check the remote URL."),
    (&["could not read from remote repository", "no such remote"], "Unable to access the remote repository."),
    (&["no upstream", "set upstream", "@{u}"], "No upstream branch set. Publish or set upstream."),
    // Read before the broad "conflict" rule, which would otherwise claim it.
    (&["nothing to merge"], "Already up to date. This branch has no changes left to merge."),
    (&["no commits of its own yet"], "This session continues an earlier one and has no commits of its own yet. Rebasing now would only drop the point it continues from. Commit its work first, or start a new session on the base branch."),
    (&["merge conflict", "rebase conflict", "conflict"], "Merge conflict detected. Resolve conflicts and retry."),
    (&["rebase in progress"], "Rebase in progress. Resolve or abort before retrying."),
    (&["not a git repository"], "This folder is not a Git repository."),
    (&["could not resolve host", "failed to connect", "connection timed out", "unable to access"], "Network error. Check your connection."),
    (&["local changes would be overwritten"], "Local changes would be overwritten. Commit or stash first."),
];

/// lib/git-error.ts `resolveGitError`: a failed git operation's message as a
/// sentence the user can act on. The first matching rule wins; an unmatched
/// message is quoted; an empty one names the verb.
pub fn git_error_message(message: &str, verb: GitVerb) -> String {
    let trimmed = message.trim();
    let normalized = if trimmed.len() >= 12 && trimmed[..12].eq_ignore_ascii_case("bad request:") {
        trimmed[12..].trim()
    } else {
        trimmed
    };
    let lower = normalized.to_lowercase();
    if lower.contains("git push") && PUSH_REJECT_HINTS.iter().any(|h| lower.contains(h)) {
        return "Remote has new changes. Pull before pushing.".into();
    }
    if let Some((_, sentence)) = RULES
        .iter()
        .find(|(hints, _)| hints.iter().any(|h| lower.contains(h)))
    {
        return (*sentence).into();
    }
    if normalized.is_empty() {
        verb.fallback().into()
    } else {
        format!("Git error: {normalized}")
    }
}

/// change-file-list.tsx: changed files as a flat list or nested under their
/// folders (folders first, single-child folder chains folded into one `a/b/c`
/// row keyed by the deepest folder), paged 300 at a time.
pub mod change_tree {
    use crate::services::files::natural_order;
    use std::collections::HashSet;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum Mode {
        #[default]
        List,
        Tree,
    }

    impl Mode {
        pub fn key(self) -> &'static str {
            match self {
                Self::List => "list",
                Self::Tree => "tree",
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Row {
        Directory {
            key: String,
            name: String,
            depth: usize,
            is_collapsed: bool,
        },
        File {
            path: String,
            depth: usize,
        },
    }

    pub const PAGE_SIZE: usize = 300;

    pub fn visible_count(total: usize, pages: usize) -> usize {
        total.min(PAGE_SIZE * pages.max(1))
    }

    /// "Show N more (M remaining)", or `None` when everything is visible.
    pub fn more_label(total: usize, visible: usize) -> Option<String> {
        let remaining = total.saturating_sub(visible);
        (remaining > 0).then(|| {
            format!(
                "Show {} more ({remaining} remaining)",
                remaining.min(PAGE_SIZE)
            )
        })
    }

    /// The row's label: the last path segment.
    pub fn file_name(path: &str) -> String {
        if path.trim().is_empty() {
            return "(unknown)".into();
        }
        if path.ends_with('/') {
            return path.into();
        }
        path.rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(path)
            .into()
    }

    struct Node {
        key: String,
        name: String,
        file: Option<String>,
        children: Vec<Node>,
    }

    pub fn rows(paths: &[String], mode: Mode, collapsed: &HashSet<String>) -> Vec<Row> {
        match mode {
            Mode::List => paths
                .iter()
                .map(|p| Row::File {
                    path: p.clone(),
                    depth: 0,
                })
                .collect(),
            Mode::Tree => {
                let mut root = Node {
                    key: String::new(),
                    name: String::new(),
                    file: None,
                    children: Vec::new(),
                };
                for path in paths {
                    let mut segments: Vec<&str> =
                        path.split('/').filter(|s| !s.is_empty()).collect();
                    if segments.is_empty() {
                        segments = vec![if path.is_empty() { "(unknown)" } else { path }];
                    }
                    let mut current = &mut root;
                    for (index, segment) in segments.iter().enumerate() {
                        if index == segments.len() - 1 {
                            current.children.push(Node {
                                key: path.clone(),
                                name: (*segment).into(),
                                file: Some(path.clone()),
                                children: Vec::new(),
                            });
                            continue;
                        }
                        let key = if current.key.is_empty() {
                            (*segment).to_owned()
                        } else {
                            format!("{}/{segment}", current.key)
                        };
                        let position = current
                            .children
                            .iter()
                            .position(|c| c.file.is_none() && c.name == *segment);
                        let position = position.unwrap_or_else(|| {
                            current.children.push(Node {
                                key,
                                name: (*segment).into(),
                                file: None,
                                children: Vec::new(),
                            });
                            current.children.len() - 1
                        });
                        current = &mut current.children[position];
                    }
                }
                sort(&mut root);
                let mut rows = Vec::new();
                append(compact(root.children), 0, collapsed, &mut rows);
                rows
            }
        }
    }

    fn sort(node: &mut Node) {
        node.children.sort_by(|a, b| {
            b.file.is_none().cmp(&a.file.is_none()).then_with(|| {
                natural_order(
                    a.file.as_deref().unwrap_or(&a.name),
                    b.file.as_deref().unwrap_or(&b.name),
                )
            })
        });
        for child in node.children.iter_mut().filter(|c| c.file.is_none()) {
            sort(child);
        }
    }

    fn compact(nodes: Vec<Node>) -> Vec<Node> {
        nodes
            .into_iter()
            .map(|mut node| {
                if node.file.is_some() {
                    return node;
                }
                while node.children.len() == 1 && node.children[0].file.is_none() {
                    let only = node.children.pop().expect("one child");
                    node.name = format!("{}/{}", node.name, only.name);
                    node.key = only.key;
                    node.children = only.children;
                }
                node.children = compact(node.children);
                node
            })
            .collect()
    }

    fn append(nodes: Vec<Node>, depth: usize, collapsed: &HashSet<String>, rows: &mut Vec<Row>) {
        for node in nodes {
            match node.file {
                Some(path) => rows.push(Row::File { path, depth }),
                None => {
                    let is_collapsed = collapsed.contains(&node.key);
                    rows.push(Row::Directory {
                        key: node.key,
                        name: node.name,
                        depth,
                        is_collapsed,
                    });
                    if !is_collapsed {
                        append(node.children, depth + 1, collapsed, rows);
                    }
                }
            }
        }
    }
}

/// Source Control over the paired desktop (lib/git-client.ts and the
/// branch-status, rebase, merge and diff-stream hooks).
#[derive(Clone)]
pub struct SourceControlService {
    calls: PanelCalls,
}

impl SourceControlService {
    pub fn new(calls: PanelCalls) -> Self {
        Self { calls }
    }

    pub fn client(&self) -> &Client {
        self.calls.client()
    }

    pub fn calls(&self) -> &PanelCalls {
        &self.calls
    }

    async fn git(&self, scope: &CheckoutScope, verb: &str) -> Result<Vec<String>, ApiError> {
        let mut segments = self.calls.base(scope).await?;
        segments.extend(["git".to_owned(), verb.to_owned()]);
        Ok(segments)
    }

    pub async fn status(&self, scope: &CheckoutScope) -> Result<GitStatusSnapshot, ApiError> {
        let segments = self.git(scope, "status").await?;
        let response: GitStatusResponse = self
            .calls
            .json(HttpMethod::Get, &segments, &[], None)
            .await?;
        Ok(response.into())
    }

    /// The working tree against HEAD, or against `base` when given (All changes).
    pub async fn changes(
        &self,
        scope: &CheckoutScope,
        base: Option<&str>,
    ) -> Result<Vec<FileChange>, ApiError> {
        #[derive(Deserialize)]
        struct Entry {
            diff: Value,
        }
        #[derive(Deserialize)]
        struct Diffs {
            diffs: Vec<Entry>,
        }
        let segments = self.git(scope, "diff").await?;
        let query: Vec<(&str, &str)> = base.map(|b| ("base", b)).into_iter().collect();
        let response: Diffs = self
            .calls
            .json(HttpMethod::Get, &segments, &query, None)
            .await?;
        Ok(response
            .diffs
            .into_iter()
            .filter_map(|e| decode_diff(e.diff).map(|diff| FileChange { diff }))
            .collect())
    }

    /// The verbs that answer the new status; push, pull and discard send no body.
    async fn status_verb(
        &self,
        scope: &CheckoutScope,
        verb: &str,
        body: Option<Value>,
    ) -> Result<GitStatusSnapshot, ApiError> {
        let segments = self.git(scope, verb).await?;
        let response: GitStatusResponse = self
            .calls
            .json(HttpMethod::Post, &segments, &[], body)
            .await?;
        Ok(response.into())
    }

    pub async fn stage(
        &self,
        scope: &CheckoutScope,
        paths: &[String],
    ) -> Result<GitStatusSnapshot, ApiError> {
        self.status_verb(scope, "stage", Some(json!({"paths": paths})))
            .await
    }

    pub async fn unstage(
        &self,
        scope: &CheckoutScope,
        paths: &[String],
    ) -> Result<GitStatusSnapshot, ApiError> {
        self.status_verb(scope, "unstage", Some(json!({"paths": paths})))
            .await
    }

    pub async fn commit(&self, scope: &CheckoutScope, message: &str) -> Result<(), ApiError> {
        let segments = self.git(scope, "commit").await?;
        self.calls
            .send(
                HttpMethod::Post,
                &segments,
                &[],
                Some(json!({"message": message})),
            )
            .await
            .map(drop)
    }

    pub async fn push(&self, scope: &CheckoutScope) -> Result<GitStatusSnapshot, ApiError> {
        self.status_verb(scope, "push", None).await
    }

    pub async fn pull(&self, scope: &CheckoutScope) -> Result<GitStatusSnapshot, ApiError> {
        self.status_verb(scope, "pull", None).await
    }

    pub async fn discard_all(&self, scope: &CheckoutScope) -> Result<GitStatusSnapshot, ApiError> {
        self.status_verb(scope, "discard", None).await
    }

    pub async fn discard(
        &self,
        scope: &CheckoutScope,
        paths: &[String],
    ) -> Result<GitStatusSnapshot, ApiError> {
        self.status_verb(scope, "discard-files", Some(json!({"paths": paths})))
            .await
    }

    pub async fn branch_status(&self, session_id: &str) -> Result<BranchStatus, ApiError> {
        #[derive(Deserialize)]
        struct Wire {
            commits_ahead: Option<usize>,
            commits_behind: Option<usize>,
            #[serde(default)]
            has_changes_to_merge: Option<bool>,
            target_branch: Option<String>,
            is_rebase_in_progress: bool,
            #[serde(default)]
            conflicted_files: Option<Vec<String>>,
            #[serde(default)]
            merges: Option<Vec<Value>>,
        }
        let run = self.calls.run(session_id).await?;
        let wire: Wire = self
            .calls
            .json(
                HttpMethod::Get,
                &["rpc", "task-runs", &run.id, "branch-status"],
                &[],
                None,
            )
            .await?;
        Ok(BranchStatus {
            commits_ahead: wire.commits_ahead,
            commits_behind: wire.commits_behind,
            has_changes_to_merge: wire.has_changes_to_merge,
            target_branch: wire.target_branch,
            is_rebase_in_progress: wire.is_rebase_in_progress,
            conflicted_files: wire.conflicted_files.unwrap_or_default(),
            merge_count: wire.merges.map_or(0, |m| m.len()),
        })
    }

    /// `old_base_branch` defaults to the new one, as `useRebase` sends it.
    pub async fn rebase(&self, session_id: &str, onto: &str) -> Result<(), ApiError> {
        let run = self.calls.run(session_id).await?;
        self.calls
            .send(
                HttpMethod::Post,
                &["rpc", "task-runs", &run.id, "rebase"],
                &[],
                Some(json!({"new_base_branch": onto, "old_base_branch": onto})),
            )
            .await
            .map(drop)
    }

    pub async fn merge(&self, session_id: &str) -> Result<(), ApiError> {
        let run = self.calls.run(session_id).await?;
        self.calls
            .send(
                HttpMethod::Post,
                &["rpc", "task-runs", &run.id, "merge"],
                &[],
                Some(json!({})),
            )
            .await
            .map(drop)
    }

    pub async fn run_diff(&self, session_id: &str) -> Result<Vec<FileChange>, ApiError> {
        let run = self.calls.run(session_id).await?;
        self.calls.diff_snapshot(&run.id, false).await
    }

    /// A file's bytes and content type.
    pub async fn file_data(
        &self,
        scope: &CheckoutScope,
        path: &str,
    ) -> Result<(Vec<u8>, String), ApiError> {
        let mut segments = self.calls.base(scope).await?;
        segments.push("binary-file".into());
        self.calls
            .bytes(&segments, &[("relative_path", path)])
            .await
    }

    /// Signals once at subscription, then whenever the checkout or its git state changes.
    pub fn updates(&self, scope: CheckoutScope) -> mpsc::Receiver<()> {
        self.calls.invalidations(scope, &["files", "git"])
    }
}

#[cfg(test)]
mod tests {
    use super::change_tree::*;
    use super::*;
    use crate::services::checkout::testing::*;
    use std::collections::HashSet;

    #[test]
    fn integration_buttons_say_why_they_are_inert() {
        let mut state = IntegrationState {
            target_branch: Some("main".into()),
            commits_ahead: 2,
            commits_behind: 1,
            ..Default::default()
        };
        assert!(state.can_rebase() && state.can_merge());
        assert_eq!(
            state.merge_hint(),
            "Replay this branch on top of main, then merge it"
        );
        assert_eq!(state.rebase_badge().as_deref(), Some("1 behind"));
        assert_eq!(state.merge_badge().as_deref(), Some("2 ahead"));
        state.has_changes_to_merge = Some(false);
        assert!(!state.can_merge());
        assert_eq!(state.merge_badge(), None);
        assert_eq!(state.merge_hint(), "These commits add no changes to main");
        state.conflicted_file_count = 1;
        assert_eq!(
            state.blocked_notice().as_deref(),
            Some("Resolve 1 conflicted file to continue")
        );
        assert!(!state.can_rebase());
        let waiting = IntegrationState::default();
        assert_eq!(waiting.rebase_label(), "Rebase onto base");
        assert_eq!(waiting.merge_hint(), "Waiting for the run's target branch");
        let merged = IntegrationState {
            did_merge: true,
            ..Default::default()
        };
        assert_eq!(merged.merge_label(), "Merged");
    }

    #[test]
    fn git_errors_become_sentences() {
        assert_eq!(
            git_error_message("Bad request: CONFLICT (content)", GitVerb::Rebase),
            "Merge conflict detected. Resolve conflicts and retry."
        );
        assert_eq!(
            git_error_message("git push failed: rejected (fetch first)", GitVerb::Push),
            "Remote has new changes. Pull before pushing."
        );
        assert_eq!(
            git_error_message("nothing to merge, conflict free", GitVerb::Merge),
            "Already up to date. This branch has no changes left to merge."
        );
        assert_eq!(
            git_error_message("  ", GitVerb::Commit),
            "Failed to commit."
        );
        assert_eq!(
            git_error_message("weird", GitVerb::Pull),
            "Git error: weird"
        );
    }

    #[test]
    fn the_change_tree_folds_single_child_chains() {
        let paths: Vec<String> = ["src/app/a.ts", "src/app/b/c.ts", "README.md", "docs/x.md"]
            .map(String::from)
            .to_vec();
        let rows = rows(&paths, Mode::Tree, &HashSet::new());
        assert_eq!(
            rows,
            [
                Row::Directory {
                    key: "docs".into(),
                    name: "docs".into(),
                    depth: 0,
                    is_collapsed: false
                },
                Row::File {
                    path: "docs/x.md".into(),
                    depth: 1
                },
                Row::Directory {
                    key: "src/app".into(),
                    name: "src/app".into(),
                    depth: 0,
                    is_collapsed: false
                },
                Row::Directory {
                    key: "src/app/b".into(),
                    name: "b".into(),
                    depth: 1,
                    is_collapsed: false
                },
                Row::File {
                    path: "src/app/b/c.ts".into(),
                    depth: 2
                },
                Row::File {
                    path: "src/app/a.ts".into(),
                    depth: 1
                },
                Row::File {
                    path: "README.md".into(),
                    depth: 0
                },
            ]
        );
        let collapsed = rows_collapsed(&paths);
        assert_eq!(collapsed.len(), 4);
        assert_eq!(
            more_label(650, visible_count(650, 1)).as_deref(),
            Some("Show 300 more (350 remaining)")
        );
        assert_eq!(more_label(10, 10), None);
        assert_eq!(file_name("a/b.md"), "b.md");
        assert_eq!(file_name(" "), "(unknown)");
    }

    fn rows_collapsed(paths: &[String]) -> Vec<Row> {
        rows(paths, Mode::Tree, &["src/app".to_owned()].into())
    }

    #[tokio::test(start_paused = true)]
    async fn verbs_reach_the_runs_routes_and_decode_the_status() {
        let status = json!({
            "status": {"staged": [{"path": "a.ts", "status": "modified"}], "modified": [{"path": "b.ts", "status": "typechange"}], "untracked": ["c.ts"], "hasChanges": true},
            "currentBranch": "chro/s", "commitsAhead": 1, "commitsBehind": 0
        });
        let desk = desk(
            move |method, path, query, body| match (method, path) {
                (_, "/rpc/tasks/s/runs") => reply(200, runs("r", Some("/w"))),
                ("GET", "/rpc/task-runs/r/git/status") => reply(200, status.clone()),
                ("POST", "/rpc/task-runs/r/git/stage") => {
                    assert_eq!(body, &json!({"paths": ["b.ts"]}));
                    reply(200, status.clone())
                }
                ("POST", "/rpc/task-runs/r/git/push") => {
                    assert!(body.is_null());
                    reply(
                        400,
                        json!({"message": "git push: rejected (non-fast-forward)"}),
                    )
                }
                ("GET", "/rpc/task-runs/r/git/diff") => {
                    assert_eq!(query["base"], "main");
                    reply(
                        200,
                        json!({"diffs": [{"path": "a.ts", "diff": diff_json("modified", "a.ts", Some("1"), Some("2"))}]}),
                    )
                }
                ("GET", "/rpc/task-runs/r/branch-status") => reply(
                    200,
                    json!({"commits_ahead": 2, "commits_behind": 0, "target_branch": "main", "is_rebase_in_progress": false,
                        "merges": [{"id": "m"}], "conflicted_files": [], "conflict_op": null}),
                ),
                ("POST", "/rpc/task-runs/r/rebase") => {
                    assert_eq!(
                        body,
                        &json!({"new_base_branch": "main", "old_base_branch": "main"})
                    );
                    reply(200, json!({"success": true, "new_base_branch": "main"}))
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let service = SourceControlService::new(PanelCalls::new(client(&desk)));
        let scope = CheckoutScope::Run("s".into());
        let snapshot = service.status(&scope).await.unwrap();
        assert_eq!(snapshot.modified[0].status, GitFileStatus::TypeChange);
        assert_eq!(snapshot.current_branch.as_deref(), Some("chro/s"));
        service.stage(&scope, &["b.ts".into()]).await.unwrap();
        let refused = service.push(&scope).await.unwrap_err();
        assert_eq!(
            git_error_message(&refused.message, GitVerb::Push),
            "Remote has new changes. Pull before pushing."
        );
        let changes = service.changes(&scope, Some("main")).await.unwrap();
        assert_eq!(changes[0].path(), "a.ts");
        let branch = service.branch_status("s").await.unwrap();
        assert_eq!(branch.merge_count, 1);
        assert_eq!(branch.target_branch.as_deref(), Some("main"));
        service.rebase("s", "main").await.unwrap();
        service.client().link().stop();
    }
}
