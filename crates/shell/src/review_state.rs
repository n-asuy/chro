use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use backend_protocol::{
    BranchInfo, BranchStatusResponse, DecoratedTreeResponse, GitScope, GitStatusResponse,
    WorkingDiffEntry,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewLoadState {
    Idle,
    Loading,
    Ready,
    Failed,
}

/// Who asked for a review refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshTrigger {
    /// The user pressed a refresh control and expects to see progress.
    User,
    /// The app keeps the panel current on its own (repository events, file
    /// saves, panel switches, completed operations).
    Background,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewLiveDiffState {
    Idle,
    Loading,
    Connected,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewOperation {
    Stage,
    Unstage,
    Commit,
    Push,
    Pull,
    DiscardAll,
    DiscardFiles,
    Merge,
    Rebase,
    ChangeTarget,
    AbortConflicts,
}

impl ReviewOperation {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stage => "Staging",
            Self::Unstage => "Unstaging",
            Self::Commit => "Committing",
            Self::Push => "Pushing",
            Self::Pull => "Pulling",
            Self::DiscardAll | Self::DiscardFiles => "Discarding",
            Self::Merge => "Merging",
            Self::Rebase => "Rebasing",
            Self::ChangeTarget => "Changing target",
            Self::AbortConflicts => "Aborting conflicts",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub status: Option<GitStatusResponse>,
    pub decorated_tree: Option<DecoratedTreeResponse>,
    pub working_diffs: Vec<WorkingDiffEntry>,
    pub all_diffs: Vec<WorkingDiffEntry>,
    pub branch_status: Option<BranchStatusResponse>,
    /// The resolved comparison base (remote default for projects, recorded
    /// target for run worktrees).
    pub base_branch: Option<String>,
    /// Branches the comparison base can be switched to, with the repository's
    /// default branch when the server reports one.
    pub branches: Vec<BranchInfo>,
    pub default_branch: Option<String>,
    /// Endpoint-specific failures retained even when the rest of the snapshot
    /// is usable. A diff failure must not hide a valid staging/status surface.
    pub warnings: Vec<String>,
    /// The scope's folder has no repository (scratch chat roots and plain
    /// folders opened as projects). Tracked separately from `warnings` so the
    /// panel can explain the state instead of printing a transport error.
    pub repository_missing: bool,
    /// This refresh skipped both diffs; the store keeps the ones it holds.
    pub diffs_omitted: bool,
}

impl ReviewSnapshot {
    /// Record an endpoint failure under a caller-supplied label. A folder that
    /// simply has no repository is a state, not a failure, so it is classified
    /// once here rather than surfaced as raw error text by every endpoint that
    /// hits it.
    pub fn record_failure(&mut self, label: &str, error: crate::git_error::GitError) {
        if error.is_missing_repository() {
            self.repository_missing = true;
        } else {
            self.warnings.push(format!("{label}: {error}"));
        }
    }

    pub fn has_any_data(&self) -> bool {
        self.status.is_some()
            || self.decorated_tree.is_some()
            || !self.working_diffs.is_empty()
            || !self.all_diffs.is_empty()
            || self.branch_status.is_some()
            || self.base_branch.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryReviewState {
    pub generation: u64,
    pub load_state: ReviewLoadState,
    pub snapshot: ReviewSnapshot,
    pub active_operation: Option<ReviewOperation>,
    pub last_error: Option<String>,
    /// Canonical `/rpc/task-runs/:id/diff` document. Kept separate from the
    /// Git RPC snapshot because the run diff tab updates incrementally while
    /// source control intentionally compares refs through `/git/diff`.
    pub live_run_diffs: Vec<WorkingDiffEntry>,
    pub live_diff_state: ReviewLiveDiffState,
    pub live_diff_error: Option<String>,
}

impl RepositoryReviewState {
    /// The diffs the scope's diff view lists: the live run document for a
    /// run worktree, the working tree's changes for a project.
    pub fn diff_entries(&self, scope: GitScope) -> &[WorkingDiffEntry] {
        match scope {
            GitScope::Run(_) => &self.live_run_diffs,
            GitScope::Project(_) => &self.snapshot.working_diffs,
        }
    }
}

impl Default for RepositoryReviewState {
    fn default() -> Self {
        Self {
            generation: 0,
            load_state: ReviewLoadState::Idle,
            snapshot: ReviewSnapshot::default(),
            active_operation: None,
            last_error: None,
            live_run_diffs: Vec::new(),
            live_diff_state: ReviewLiveDiffState::Idle,
            live_diff_error: None,
        }
    }
}

/// Every repository's review state, keyed by scope.
///
/// The services write it and the window holds a copy that the feed keeps up
/// to date with the repositories that changed. Each repository's state (file
/// contents of every diff included) is shared, not owned: sending one costs a
/// reference count, and an update copies only the repository it changes, and
/// only when it changes something.
#[derive(Clone, Debug, Default)]
pub struct ReviewStore {
    states: HashMap<GitScope, Arc<RepositoryReviewState>>,
    /// Scopes written since the feed last took them.
    changed: HashSet<GitScope>,
}

impl PartialEq for ReviewStore {
    fn eq(&self, other: &Self) -> bool {
        self.states == other.states
    }
}

impl Eq for ReviewStore {}

impl ReviewStore {
    pub fn scopes(&self) -> impl Iterator<Item = GitScope> + '_ {
        self.states.keys().copied()
    }

    pub fn state(&self, scope: GitScope) -> Option<&RepositoryReviewState> {
        self.states.get(&scope).map(Arc::as_ref)
    }

    /// The scope's state as a shared handle a render pass can hold while it
    /// borrows the shell mutably; an unknown scope reads as the default.
    pub fn shared_state(&self, scope: GitScope) -> Arc<RepositoryReviewState> {
        self.states.get(&scope).cloned().unwrap_or_default()
    }

    /// The repositories written since the last call, with their state.
    pub fn take_changes(&mut self) -> HashMap<GitScope, Arc<RepositoryReviewState>> {
        self.changed
            .drain()
            .filter_map(|scope| Some((scope, self.states.get(&scope)?.clone())))
            .collect()
    }

    /// Takes the repositories another store reported changed. Returns each
    /// with the state it replaced (the default for a new one).
    pub fn apply_changes(
        &mut self,
        changes: HashMap<GitScope, Arc<RepositoryReviewState>>,
    ) -> Vec<(GitScope, Arc<RepositoryReviewState>)> {
        changes
            .into_iter()
            .map(|(scope, state)| {
                let previous = self.states.insert(scope, state).unwrap_or_default();
                (scope, previous)
            })
            .collect()
    }

    /// The scope's state for writing, detached from any copy still holding
    /// it. Call only once the update is known to change something.
    fn state_mut(&mut self, scope: GitScope) -> &mut RepositoryReviewState {
        self.changed.insert(scope);
        Arc::make_mut(self.states.entry(scope).or_default())
    }

    /// Start a refresh and return its generation. A scope that already shows
    /// a snapshot keeps showing it as `Ready` while a background refresh runs;
    /// only a refresh the user asked for, or one with nothing loaded yet,
    /// reports progress.
    pub fn begin_refresh(&mut self, scope: GitScope, trigger: RefreshTrigger) -> u64 {
        let state = self.state_mut(scope);
        state.generation = state.generation.wrapping_add(1);
        if trigger == RefreshTrigger::User || state.load_state != ReviewLoadState::Ready {
            state.load_state = ReviewLoadState::Loading;
        }
        state.last_error = None;
        state.generation
    }

    pub fn apply_refresh(
        &mut self,
        scope: GitScope,
        generation: u64,
        result: Result<ReviewSnapshot, String>,
    ) -> bool {
        let current = self.state(scope).map_or(0, |state| state.generation);
        if generation != current {
            return false;
        }
        let state = self.state_mut(scope);
        match result {
            Ok(mut snapshot) => {
                if std::mem::take(&mut snapshot.diffs_omitted) {
                    let previous = std::mem::take(&mut state.snapshot);
                    snapshot.working_diffs = previous.working_diffs;
                    snapshot.all_diffs = previous.all_diffs;
                }
                state.load_state = if !snapshot.has_any_data() && !snapshot.warnings.is_empty() {
                    ReviewLoadState::Failed
                } else {
                    ReviewLoadState::Ready
                };
                state.last_error = if state.load_state == ReviewLoadState::Failed {
                    Some(snapshot.warnings.join("\n"))
                } else {
                    None
                };
                state.snapshot = snapshot;
            }
            Err(error) => {
                state.load_state = ReviewLoadState::Failed;
                state.last_error = Some(error);
            }
        }
        true
    }

    pub fn begin_operation(&mut self, scope: GitScope, operation: ReviewOperation) {
        let state = self.state_mut(scope);
        state.active_operation = Some(operation);
        state.last_error = None;
    }

    pub fn finish_operation(
        &mut self,
        scope: GitScope,
        operation: ReviewOperation,
        result: Result<(), crate::git_error::GitError>,
    ) {
        let state = self.state_mut(scope);
        if state.active_operation == Some(operation) {
            state.active_operation = None;
        }
        state.last_error = result.err().map(|error| error.message);
    }

    pub fn begin_live_diff(&mut self, scope: GitScope) -> bool {
        let changed = self.state(scope).is_none_or(|state| {
            state.live_diff_state != ReviewLiveDiffState::Loading
                || !state.live_run_diffs.is_empty()
                || state.live_diff_error.is_some()
        });
        if changed {
            let state = self.state_mut(scope);
            state.live_run_diffs.clear();
            state.live_diff_state = ReviewLiveDiffState::Loading;
            state.live_diff_error = None;
        }
        changed
    }

    pub fn apply_live_diff(&mut self, scope: GitScope, diffs: Vec<WorkingDiffEntry>) -> bool {
        let changed = self.state(scope).is_none_or(|state| {
            state.live_diff_state != ReviewLiveDiffState::Connected
                || state.live_run_diffs != diffs
                || state.live_diff_error.is_some()
        });
        if changed {
            let state = self.state_mut(scope);
            state.live_run_diffs = diffs;
            state.live_diff_state = ReviewLiveDiffState::Connected;
            state.live_diff_error = None;
        }
        changed
    }

    pub fn disconnect_live_diff(&mut self, scope: GitScope, error: Option<String>) -> bool {
        let changed = self.state(scope).is_none_or(|state| {
            state.live_diff_state != ReviewLiveDiffState::Disconnected
                || state.live_diff_error != error
        });
        if changed {
            let state = self.state_mut(scope);
            state.live_diff_state = ReviewLiveDiffState::Disconnected;
            state.live_diff_error = error;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::ProjectId;
    use uuid::Uuid;

    fn scope() -> GitScope {
        GitScope::Project(ProjectId::from_uuid(Uuid::nil()))
    }

    fn other_scope() -> GitScope {
        GitScope::Project(ProjectId::from_uuid(Uuid::from_u128(1)))
    }

    fn modified(path: &str, content: &str) -> WorkingDiffEntry {
        WorkingDiffEntry {
            path: path.into(),
            diff: backend_protocol::Diff {
                change: backend_protocol::DiffChangeKind::Modified,
                old_path: None,
                new_path: None,
                old_content: Some("old".into()),
                new_content: Some(content.into()),
                content_omitted: false,
                additions: Some(1),
                deletions: Some(1),
                is_binary: false,
                content_signature: None,
            },
        }
    }

    fn shares(left: &ReviewStore, right: &ReviewStore, scope: GitScope) -> bool {
        Arc::ptr_eq(&left.states[&scope], &right.states[&scope])
    }

    /// The UI feed takes a copy of the store on every revision and compares
    /// it with the previous one on the UI thread. A copy must share each
    /// repository's state, file contents included, instead of duplicating it.
    #[test]
    fn a_copy_shares_every_repository_state() {
        let mut store = ReviewStore::default();
        store.apply_live_diff(scope(), vec![modified("a.rs", "a")]);
        store.apply_live_diff(other_scope(), vec![modified("b.rs", "b")]);
        let copy = store.clone();
        assert!(shares(&store, &copy, scope()));
        assert!(shares(&store, &copy, other_scope()));
    }

    #[test]
    fn changing_one_repository_leaves_the_others_shared() {
        let mut store = ReviewStore::default();
        store.apply_live_diff(scope(), vec![modified("a.rs", "a")]);
        store.apply_live_diff(other_scope(), vec![modified("b.rs", "b")]);
        let copy = store.clone();
        assert!(store.apply_live_diff(scope(), vec![modified("a.rs", "a2")]));
        assert!(!shares(&store, &copy, scope()));
        assert!(shares(&store, &copy, other_scope()));
        assert_ne!(store, copy);
        assert_eq!(
            copy.state(scope()).unwrap().live_run_diffs,
            vec![modified("a.rs", "a")]
        );
    }

    #[test]
    fn updates_that_change_nothing_keep_the_state_shared() {
        let mut store = ReviewStore::default();
        let stale = store.begin_refresh(scope(), RefreshTrigger::User);
        store.begin_refresh(scope(), RefreshTrigger::User);
        store.apply_live_diff(scope(), vec![modified("a.rs", "a")]);
        let copy = store.clone();
        assert!(!store.apply_live_diff(scope(), vec![modified("a.rs", "a")]));
        assert!(!store.apply_refresh(scope(), stale, Ok(ReviewSnapshot::default())));
        assert!(shares(&store, &copy, scope()));

        assert!(store.disconnect_live_diff(scope(), None));
        let copy = store.clone();
        assert!(!store.disconnect_live_diff(scope(), None));
        assert!(shares(&store, &copy, scope()));
    }

    fn loaded_snapshot() -> ReviewSnapshot {
        ReviewSnapshot {
            working_diffs: vec![modified("a.rs", "a")],
            ..ReviewSnapshot::default()
        }
    }

    #[test]
    fn first_load_shows_progress_whoever_asked() {
        let mut store = ReviewStore::default();
        store.begin_refresh(scope(), RefreshTrigger::Background);
        assert_eq!(
            store.state(scope()).unwrap().load_state,
            ReviewLoadState::Loading
        );
    }

    /// Repository events, saves and panel switches refresh a loaded panel on
    /// their own. They must revalidate in place: the refresh button must not
    /// turn into a spinner and the loaded data must stay on screen.
    #[test]
    fn background_refresh_of_a_loaded_scope_stays_ready() {
        let mut store = ReviewStore::default();
        let first = store.begin_refresh(scope(), RefreshTrigger::User);
        store.apply_refresh(scope(), first, Ok(loaded_snapshot()));

        let background = store.begin_refresh(scope(), RefreshTrigger::Background);
        let state = store.state(scope()).unwrap();
        assert_eq!(state.load_state, ReviewLoadState::Ready);
        assert_eq!(state.snapshot, loaded_snapshot());

        let newer = ReviewSnapshot::default();
        assert!(store.apply_refresh(scope(), background, Ok(newer.clone())));
        assert_eq!(store.state(scope()).unwrap().snapshot, newer);
    }

    #[test]
    fn user_refresh_of_a_loaded_scope_shows_progress() {
        let mut store = ReviewStore::default();
        let first = store.begin_refresh(scope(), RefreshTrigger::Background);
        store.apply_refresh(scope(), first, Ok(loaded_snapshot()));

        store.begin_refresh(scope(), RefreshTrigger::User);
        assert_eq!(
            store.state(scope()).unwrap().load_state,
            ReviewLoadState::Loading
        );
    }

    #[test]
    fn a_copy_takes_only_the_repositories_that_changed() {
        let mut store = ReviewStore::default();
        let generation = store.begin_refresh(scope(), RefreshTrigger::User);
        store.begin_refresh(other_scope(), RefreshTrigger::User);
        let mut copy = ReviewStore::default();
        let replaced = copy.apply_changes(store.take_changes());
        assert_eq!(replaced.len(), 2);
        assert!(replaced
            .iter()
            .all(|(_, previous)| previous.load_state == ReviewLoadState::Idle));
        assert_eq!(copy, store);
        assert!(store.take_changes().is_empty());

        assert!(!store.apply_refresh(scope(), generation + 1, Ok(ReviewSnapshot::default())));
        assert!(
            store.take_changes().is_empty(),
            "a stale refresh changes nothing"
        );
        store.apply_refresh(scope(), generation, Ok(ReviewSnapshot::default()));
        let changes = store.take_changes();
        assert_eq!(changes.keys().copied().collect::<Vec<_>>(), [scope()]);
        let replaced = copy.apply_changes(changes);
        assert_eq!(replaced[0].1.load_state, ReviewLoadState::Loading);
        assert_eq!(
            copy.state(scope()).unwrap().load_state,
            ReviewLoadState::Ready
        );
        assert_eq!(copy, store);
    }

    #[test]
    fn background_refresh_after_a_failure_shows_the_retry() {
        let mut store = ReviewStore::default();
        let first = store.begin_refresh(scope(), RefreshTrigger::User);
        store.apply_refresh(scope(), first, Err("offline".into()));

        store.begin_refresh(scope(), RefreshTrigger::Background);
        assert_eq!(
            store.state(scope()).unwrap().load_state,
            ReviewLoadState::Loading
        );
    }

    #[test]
    fn stale_refresh_cannot_replace_a_newer_snapshot() {
        let mut store = ReviewStore::default();
        let old = store.begin_refresh(scope(), RefreshTrigger::User);
        let current = store.begin_refresh(scope(), RefreshTrigger::User);
        assert!(!store.apply_refresh(
            scope(),
            old,
            Ok(ReviewSnapshot {
                warnings: vec!["stale".into()],
                ..ReviewSnapshot::default()
            })
        ));
        assert!(store.apply_refresh(scope(), current, Ok(ReviewSnapshot::default())));
        assert_eq!(
            store.state(scope()).unwrap().load_state,
            ReviewLoadState::Ready
        );
        assert!(store.state(scope()).unwrap().snapshot.warnings.is_empty());
    }

    #[test]
    fn a_refresh_without_diffs_keeps_the_previous_diffs_and_takes_the_rest() {
        let mut store = ReviewStore::default();
        let generation = store.begin_refresh(scope(), RefreshTrigger::User);
        let full = ReviewSnapshot {
            working_diffs: vec![modified("a.rs", "a")],
            all_diffs: vec![modified("a.rs", "a"), modified("b.rs", "b")],
            base_branch: Some("main".into()),
            ..ReviewSnapshot::default()
        };
        store.apply_refresh(scope(), generation, Ok(full));

        let generation = store.begin_refresh(scope(), RefreshTrigger::Background);
        let light = ReviewSnapshot {
            base_branch: Some("release".into()),
            diffs_omitted: true,
            ..ReviewSnapshot::default()
        };
        store.apply_refresh(scope(), generation, Ok(light));
        let snapshot = &store.state(scope()).unwrap().snapshot;
        assert_eq!(snapshot.working_diffs, [modified("a.rs", "a")]);
        assert_eq!(snapshot.all_diffs.len(), 2);
        assert_eq!(snapshot.base_branch.as_deref(), Some("release"));
        assert!(!snapshot.diffs_omitted);
    }

    #[test]
    fn partial_endpoint_failure_keeps_the_usable_snapshot_ready() {
        let mut store = ReviewStore::default();
        let generation = store.begin_refresh(scope(), RefreshTrigger::User);
        let snapshot = ReviewSnapshot {
            working_diffs: vec![WorkingDiffEntry {
                path: "src/lib.rs".into(),
                diff: backend_protocol::Diff {
                    change: backend_protocol::DiffChangeKind::Modified,
                    old_path: None,
                    new_path: None,
                    old_content: Some("old".into()),
                    new_content: Some("new".into()),
                    content_omitted: false,
                    additions: Some(1),
                    deletions: Some(1),
                    is_binary: false,
                    content_signature: None,
                },
            }],
            warnings: vec!["decorated tree unavailable".into()],
            ..ReviewSnapshot::default()
        };
        store.apply_refresh(scope(), generation, Ok(snapshot));
        let state = store.state(scope()).unwrap();
        assert_eq!(state.load_state, ReviewLoadState::Ready);
        assert_eq!(state.snapshot.working_diffs.len(), 1);
        assert_eq!(state.snapshot.warnings.len(), 1);
    }

    #[test]
    fn a_folder_without_a_repository_is_classified_instead_of_reported_as_an_error() {
        let mut store = ReviewStore::default();
        let generation = store.begin_refresh(scope(), RefreshTrigger::User);
        let mut snapshot = ReviewSnapshot::default();
        let not_repository = || crate::git_error::GitError {
            failure: Some(server_contract::GitFailure::NotRepository),
            message: "git command failed: fatal: not a git repository \
                      (or any of the parent directories): .git"
                .into(),
        };
        snapshot.record_failure("Git status", not_repository());
        snapshot.record_failure("Changed files tree", not_repository());
        store.apply_refresh(scope(), generation, Ok(snapshot));
        let state = store.state(scope()).unwrap();
        assert!(state.snapshot.repository_missing);
        assert!(state.snapshot.warnings.is_empty());
        assert_eq!(state.load_state, ReviewLoadState::Ready);
        assert_eq!(state.last_error, None);
    }

    #[test]
    fn a_real_endpoint_failure_still_reaches_the_panel() {
        let mut snapshot = ReviewSnapshot::default();
        snapshot.record_failure(
            "Branch diff",
            crate::git_error::GitError {
                failure: None,
                message: "git diff failed: 500 Internal Server Error".into(),
            },
        );
        assert!(!snapshot.repository_missing);
        assert_eq!(
            snapshot.warnings,
            vec!["Branch diff: git diff failed: 500 Internal Server Error".to_string()]
        );
    }

    #[test]
    fn operation_failure_clears_busy_state_but_keeps_error_visible() {
        let mut store = ReviewStore::default();
        store.begin_operation(scope(), ReviewOperation::Push);
        store.finish_operation(
            scope(),
            ReviewOperation::Push,
            Err(crate::git_error::GitError {
                failure: None,
                message: "rejected".into(),
            }),
        );
        let state = store.state(scope()).unwrap();
        assert_eq!(state.active_operation, None);
        assert_eq!(state.last_error.as_deref(), Some("rejected"));
    }

    #[test]
    fn live_diff_reconnect_retains_data_until_a_fresh_snapshot_arrives() {
        let mut store = ReviewStore::default();
        store.begin_live_diff(scope());
        let diff = WorkingDiffEntry {
            path: "src/lib.rs".into(),
            diff: backend_protocol::Diff {
                change: backend_protocol::DiffChangeKind::Modified,
                old_path: Some("src/lib.rs".into()),
                new_path: Some("src/lib.rs".into()),
                old_content: Some("old".into()),
                new_content: Some("new".into()),
                content_omitted: false,
                additions: Some(1),
                deletions: Some(1),
                is_binary: false,
                content_signature: None,
            },
        };
        store.apply_live_diff(scope(), vec![diff.clone()]);
        store.disconnect_live_diff(scope(), Some("offline".into()));
        let disconnected = store.state(scope()).unwrap();
        assert_eq!(
            disconnected.live_diff_state,
            ReviewLiveDiffState::Disconnected
        );
        assert_eq!(disconnected.live_run_diffs, vec![diff]);

        store.apply_live_diff(scope(), Vec::new());
        let recovered = store.state(scope()).unwrap();
        assert_eq!(recovered.live_diff_state, ReviewLiveDiffState::Connected);
        assert!(recovered.live_run_diffs.is_empty());
        assert_eq!(recovered.live_diff_error, None);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SessionConflict<'a> {
    pub operation: ui_core::i18n::TranslationKey,
    pub files: Vec<&'a str>,
    pub total: usize,
    /// Git stopped on conflicted files (as opposed to a paused operation
    /// with nothing left to resolve).
    pub stopped: bool,
    /// Neither the agent nor a review operation is touching the worktree,
    /// so resolving or aborting may start.
    pub actionable: bool,
}

pub fn session_conflict(
    scratch: bool,
    status: &BranchStatusResponse,
    sending: bool,
    busy: bool,
) -> Option<SessionConflict<'_>> {
    use server_contract::ConflictOp;
    use ui_core::i18n::TranslationKey as T;
    if scratch
        || (!status.is_rebase_in_progress
            && status.conflicted_files.is_empty()
            && status.conflict_op.is_none())
    {
        return None;
    }
    Some(SessionConflict {
        operation: match status.conflict_op {
            Some(ConflictOp::Merge) => T::ConflictOperationMerge,
            Some(ConflictOp::CherryPick) => T::ConflictOperationCherryPick,
            Some(ConflictOp::Revert) => T::ConflictOperationRevert,
            Some(ConflictOp::Rebase) | None => T::ConflictOperationRebase,
        },
        files: status
            .conflicted_files
            .iter()
            .take(8)
            .map(String::as_str)
            .collect(),
        total: status.conflicted_files.len(),
        stopped: !status.conflicted_files.is_empty(),
        actionable: !sending && !busy,
    })
}

/// The follow-up sent when the user hands the stopped operation to the
/// session's agent.
pub fn conflict_resolution_prompt(
    locale: ui_core::i18n::Locale,
    conflict: &SessionConflict<'_>,
    branch: &str,
    target: &str,
) -> String {
    use ui_core::i18n::TranslationKey as T;
    let operation = match locale {
        ui_core::i18n::Locale::En => locale.original_text(conflict.operation).to_lowercase(),
        ui_core::i18n::Locale::Ja => locale.original_text(conflict.operation).to_owned(),
    };
    let listed = conflict.files.join(", ");
    let files = if conflict.total > conflict.files.len() {
        locale
            .original_text(T::ConflictFilesAndMore)
            .replace("{files}", &listed)
            .replace(
                "{count}",
                &(conflict.total - conflict.files.len()).to_string(),
            )
    } else {
        listed
    };
    let template = if conflict.files.is_empty() {
        T::ConflictResolvePromptNoFiles
    } else {
        T::ConflictResolvePrompt
    };
    locale
        .original_text(template)
        .replace("{operation}", &operation)
        .replace("{branch}", branch)
        .replace("{target}", target)
        .replace("{files}", &files)
}

#[cfg(test)]
mod session_conflict_tests {
    use super::*;
    use ui_core::i18n::{Locale, TranslationKey as T};

    fn status() -> BranchStatusResponse {
        BranchStatusResponse {
            commits_ahead: None,
            has_changes_to_merge: None,
            commits_behind: None,
            target_branch: None,
            is_rebase_in_progress: true,
            merges: vec![],
            conflicted_files: vec![],
            conflict_op: None,
        }
    }

    #[test]
    fn rebase_without_conflicted_files_is_in_progress_and_actionable() {
        let status = status();
        let conflict = session_conflict(false, &status, false, false).unwrap();
        assert!(!conflict.stopped);
        assert!(conflict.actionable);
        assert!(session_conflict(true, &status, false, false).is_none());
    }

    #[test]
    fn running_agent_or_review_operation_blocks_actions() {
        let mut status = status();
        status.conflicted_files = vec!["cli/daemon.ts".into()];
        assert!(
            !session_conflict(false, &status, true, false)
                .unwrap()
                .actionable
        );
        assert!(
            !session_conflict(false, &status, false, true)
                .unwrap()
                .actionable
        );
    }

    #[test]
    fn conflicted_files_mark_the_operation_stopped_and_cap_the_visible_list() {
        let mut status = status();
        status.conflicted_files = (0..10).map(|n| format!("file-{n}")).collect();
        let conflict = session_conflict(false, &status, false, false).unwrap();
        assert!(conflict.stopped);
        assert_eq!(conflict.files.len(), 8);
        assert_eq!(conflict.total, 10);
        status.conflict_op = Some(server_contract::ConflictOp::Merge);
        assert_eq!(
            session_conflict(false, &status, false, false)
                .unwrap()
                .operation,
            T::ConflictOperationMerge
        );
    }

    #[test]
    fn resolution_prompt_names_route_and_every_visible_file() {
        let mut status = status();
        status.conflicted_files = vec!["cli/daemon.ts".into(), "cli/main.ts".into()];
        let conflict = session_conflict(false, &status, false, false).unwrap();
        let prompt = conflict_resolution_prompt(Locale::En, &conflict, "ch/c187-amend", "main");
        assert_eq!(
            prompt,
            "The rebase 'ch/c187-amend' → 'main' stopped on conflicts in cli/daemon.ts, cli/main.ts. \
             Resolve them while keeping the intent of both sides, run the relevant checks, \
             then continue the rebase until it completes."
        );
        let ja = conflict_resolution_prompt(Locale::Ja, &conflict, "ch/c187-amend", "main");
        assert!(ja.contains("cli/daemon.ts, cli/main.ts"));
        assert!(ja.contains("「ch/c187-amend」"));
    }

    #[test]
    fn resolution_prompt_without_files_or_with_hidden_files() {
        let mut status = status();
        let conflict = session_conflict(false, &status, false, false).unwrap();
        assert_eq!(
            conflict_resolution_prompt(Locale::En, &conflict, "topic", "main"),
            "The rebase 'topic' → 'main' is paused. \
             Resolve whatever is blocking it, run the relevant checks, \
             then continue the rebase until it completes."
        );
        status.conflicted_files = (0..10).map(|n| format!("f{n}")).collect();
        let conflict = session_conflict(false, &status, false, false).unwrap();
        let prompt = conflict_resolution_prompt(Locale::En, &conflict, "topic", "main");
        assert!(prompt.contains("f7 and 2 more files."));
    }
}
