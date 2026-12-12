//! The state of the Source Control panel for one checkout. Git failures are
//! reported as toasts with the desktop's sentence; a change whose answer was
//! lost reads the checkout again, since it may have taken effect.
use crate::api::ApiError;
use crate::screens::dock::Panels;
use crate::services::checkout::{is_outcome_unknown, CheckoutScope, FileChange};
use crate::services::source_control::change_tree::Mode;
use crate::services::source_control::{
    git_error_message, BranchStatus, GitStatusSnapshot, GitVerb, IntegrationState,
};
use gpui::{AsyncApp, Context, Task, WeakEntity};
use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

/// "All changes" compares the branch with its target; "Uncommitted" is the working tree only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeScope {
    All,
    Uncommitted,
}

/// Persisted like the desktop's `chro.sourceControl.fileViewMode`.
pub const VIEW_MODE_KEY: &str = "chro.sourceControl.fileViewMode";

/// What the panel draws.
#[derive(Clone, Debug)]
pub struct GitView {
    pub checkout: CheckoutScope,
    pub status: Option<GitStatusSnapshot>,
    pub branch: Option<BranchStatus>,
    /// The files of the selected scope with their line counts.
    pub changes: Vec<FileChange>,
    pub scope: ChangeScope,
    pub view_mode: Mode,
    pub commit_message: String,
    pub collapsed_sections: HashSet<String>,
    pub collapsed_folders: HashSet<String>,
    pub is_loading: bool,
    pub is_committing: bool,
    pub is_rebasing: bool,
    pub is_merging: bool,
    pub did_merge: bool,
}

impl GitView {
    /// A checkout's view before anything is loaded: a session's worktree
    /// opens on all its changes, a project on what is uncommitted, and the
    /// message starts empty.
    fn new(checkout: CheckoutScope, view_mode: Mode) -> Self {
        Self {
            scope: if checkout.is_run() {
                ChangeScope::All
            } else {
                ChangeScope::Uncommitted
            },
            checkout,
            status: None,
            branch: None,
            changes: Vec::new(),
            view_mode,
            commit_message: String::new(),
            collapsed_sections: HashSet::new(),
            collapsed_folders: HashSet::new(),
            is_loading: false,
            is_committing: false,
            is_rebasing: false,
            is_merging: false,
            did_merge: false,
        }
    }

    /// A landed commit empties the message; a refused one (a failing hook,
    /// say) keeps the draft to be fixed and committed again.
    fn finish_commit(&mut self, landed: bool) {
        self.is_committing = false;
        if landed {
            self.commit_message.clear();
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        self.checkout.session_id()
    }

    /// The run's target branch; the project compares against main.
    pub fn base_ref(&self) -> Option<String> {
        if self.checkout.is_run() {
            self.branch.as_ref().and_then(|b| b.target_branch.clone())
        } else {
            Some("main".into())
        }
    }

    pub fn integration(&self) -> IntegrationState {
        let branch = self.branch.clone().unwrap_or_default();
        IntegrationState {
            target_branch: branch.target_branch,
            commits_ahead: branch.commits_ahead.unwrap_or(0),
            commits_behind: branch.commits_behind.unwrap_or(0),
            has_changes_to_merge: branch.has_changes_to_merge,
            conflicted_file_count: branch.conflicted_files.len(),
            is_rebase_in_progress: branch.is_rebase_in_progress,
            is_rebasing: self.is_rebasing,
            is_merging: self.is_merging,
            did_merge: self.did_merge,
        }
    }

    pub fn staged_count(&self) -> usize {
        self.status.as_ref().map_or(0, |s| s.staged.len())
    }

    pub fn changes_count(&self) -> usize {
        self.status
            .as_ref()
            .map_or(0, |s| s.modified.len() + s.untracked.len())
    }

    pub fn can_commit(&self) -> bool {
        self.staged_count() > 0 && !self.commit_message.trim().is_empty()
    }

    pub fn push_count(&self) -> usize {
        self.status.as_ref().map_or(0, |s| s.commits_ahead)
    }

    pub fn pull_count(&self) -> usize {
        self.status.as_ref().map_or(0, |s| s.commits_behind)
    }

    pub fn can_view_all_changes(&self) -> bool {
        if self.is_loading {
            return false;
        }
        match self.scope {
            ChangeScope::All => !self.changes.is_empty(),
            ChangeScope::Uncommitted => self.staged_count() + self.changes_count() > 0,
        }
    }

    pub fn counts(&self, path: &str) -> (usize, usize) {
        self.changes
            .iter()
            .find(|c| c.path() == path)
            .map_or((0, 0), |c| {
                (c.diff.additions.unwrap_or(0), c.diff.deletions.unwrap_or(0))
            })
    }

    pub fn clone_view(&self) -> GitView {
        self.clone()
    }
}

pub struct SourceControlModel {
    view: GitView,
    panels: Rc<Panels>,
    _follow: Task<()>,
}

impl Deref for SourceControlModel {
    type Target = GitView;
    fn deref(&self) -> &GitView {
        &self.view
    }
}

impl DerefMut for SourceControlModel {
    fn deref_mut(&mut self) -> &mut GitView {
        &mut self.view
    }
}

impl SourceControlModel {
    /// Loads, then follows the checkout's changes while the model lives.
    pub fn new(panels: Rc<Panels>, checkout: CheckoutScope, cx: &mut Context<Self>) -> Self {
        let view_mode = match panels.defaults.string(VIEW_MODE_KEY).as_deref() {
            Some("tree") => Mode::Tree,
            _ => Mode::List,
        };
        let mut updates = panels.source_control.updates(checkout.clone());
        let follow = cx.spawn(async move |this, cx| {
            while updates.recv().await.is_some() {
                if reload(this.clone(), cx).await.is_err() {
                    return;
                }
            }
        });
        Self {
            view: GitView::new(checkout, view_mode),
            panels,
            _follow: follow,
        }
    }

    pub fn set_scope(&mut self, scope: ChangeScope, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.view.scope = scope;
            self.load_changes(cx);
            cx.notify();
        }
    }

    pub fn toggle_view_mode(&mut self, cx: &mut Context<Self>) {
        self.view.view_mode = match self.view_mode {
            Mode::List => Mode::Tree,
            Mode::Tree => Mode::List,
        };
        self.panels
            .defaults
            .set_string(VIEW_MODE_KEY, Some(self.view_mode.key()));
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            reload(this, cx).await.ok();
        })
        .detach();
    }

    fn load_changes(&mut self, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            load_changes(this, cx).await.ok();
        })
        .detach();
    }

    pub fn stage(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let (service, scope) = (self.panels.source_control.clone(), self.checkout.clone());
        self.apply(GitVerb::Stage, cx, async move {
            service.stage(&scope, &paths).await
        });
    }

    pub fn unstage(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let (service, scope) = (self.panels.source_control.clone(), self.checkout.clone());
        self.apply(GitVerb::Unstage, cx, async move {
            service.unstage(&scope, &paths).await
        });
    }

    pub fn stage_all(&mut self, cx: &mut Context<Self>) {
        let paths = self.status.as_ref().map_or_else(Vec::new, |s| {
            s.modified
                .iter()
                .map(|e| e.path.clone())
                .chain(s.untracked.iter().cloned())
                .collect()
        });
        self.stage(paths, cx);
    }

    pub fn unstage_all(&mut self, cx: &mut Context<Self>) {
        let paths = self.status.as_ref().map_or_else(Vec::new, |s| {
            s.staged.iter().map(|e| e.path.clone()).collect()
        });
        self.unstage(paths, cx);
    }

    pub fn discard(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let (service, scope) = (self.panels.source_control.clone(), self.checkout.clone());
        self.apply(GitVerb::DiscardFiles, cx, async move {
            service.discard(&scope, &paths).await
        });
    }

    pub fn discard_all(&mut self, cx: &mut Context<Self>) {
        let (service, scope) = (self.panels.source_control.clone(), self.checkout.clone());
        self.apply(GitVerb::Discard, cx, async move {
            service.discard_all(&scope).await
        });
    }

    pub fn push(&mut self, cx: &mut Context<Self>) {
        let (service, scope) = (self.panels.source_control.clone(), self.checkout.clone());
        self.remote(GitVerb::Push, "Push to remote", cx, async move {
            service.push(&scope).await
        });
    }

    pub fn pull(&mut self, cx: &mut Context<Self>) {
        let (service, scope) = (self.panels.source_control.clone(), self.checkout.clone());
        self.remote(GitVerb::Pull, "Pull from remote", cx, async move {
            service.pull(&scope).await
        });
    }

    pub fn commit(&mut self, cx: &mut Context<Self>) {
        if !self.can_commit() || self.is_committing {
            return;
        }
        self.view.is_committing = true;
        cx.notify();
        let (service, scope, message) = (
            self.panels.source_control.clone(),
            self.checkout.clone(),
            self.commit_message.clone(),
        );
        let panels = self.panels.clone();
        cx.spawn(async move |this, cx| {
            let result = service.commit(&scope, &message).await;
            let ok = result.is_ok();
            if this
                .update(cx, |this, cx| {
                    this.view.finish_commit(ok);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            match result {
                Ok(()) => {
                    reload(this, cx).await.ok();
                }
                Err(error) => failed(&panels, this, error, GitVerb::Commit, cx).await,
            }
        })
        .detach();
    }

    pub fn rebase(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(base)) = (self.session_id().map(str::to_owned), self.base_ref())
        else {
            return;
        };
        if !self.integration().can_rebase() {
            return;
        }
        self.view.is_rebasing = true;
        cx.notify();
        let (service, panels) = (self.panels.source_control.clone(), self.panels.clone());
        cx.spawn(async move |this, cx| {
            let result = service.rebase(&session, &base).await;
            this.update(cx, |this, cx| {
                this.view.is_rebasing = false;
                cx.notify();
            })
            .ok();
            if let Err(error) = result {
                cx.update(|cx| {
                    panels.toast(git_error_message(&error.message, GitVerb::Rebase), cx)
                });
            }
            reload(this, cx).await.ok();
        })
        .detach();
    }

    pub fn merge(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session_id().map(str::to_owned) else {
            return;
        };
        if !self.integration().can_merge() {
            return;
        }
        self.view.is_merging = true;
        cx.notify();
        let (service, panels) = (self.panels.source_control.clone(), self.panels.clone());
        cx.spawn(async move |this, cx| {
            let result = service.merge(&session).await;
            this.update(cx, |this, cx| {
                this.view.is_merging = false;
                this.view.did_merge = result.is_ok();
                cx.notify();
            })
            .ok();
            if let Err(error) = result {
                cx.update(|cx| panels.toast(git_error_message(&error.message, GitVerb::Merge), cx));
            }
            reload(this, cx).await.ok();
        })
        .detach();
    }

    /// A verb that answers the new status.
    fn apply(
        &mut self,
        verb: GitVerb,
        cx: &mut Context<Self>,
        call: impl std::future::Future<Output = Result<GitStatusSnapshot, ApiError>> + 'static,
    ) {
        let panels = self.panels.clone();
        cx.spawn(async move |this, cx| match call.await {
            Ok(status) => {
                if this
                    .update(cx, |this, cx| {
                        this.view.status = Some(status);
                        cx.notify();
                    })
                    .is_ok()
                {
                    load_changes(this, cx).await.ok();
                }
            }
            Err(error) => failed(&panels, this, error, verb, cx).await,
        })
        .detach();
    }

    /// Push and Pull: the panel shows its spinner, the desktop confirms with a toast.
    fn remote(
        &mut self,
        verb: GitVerb,
        notice: &'static str,
        cx: &mut Context<Self>,
        call: impl std::future::Future<Output = Result<GitStatusSnapshot, ApiError>> + 'static,
    ) {
        self.view.is_loading = true;
        cx.notify();
        let panels = self.panels.clone();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.view.is_loading = false;
                if let Ok(status) = &result {
                    this.view.status = Some(status.clone());
                }
                cx.notify();
            })
            .ok();
            match result {
                Ok(_) => cx.update(|cx| panels.toast(notice, cx)),
                Err(error) => failed(&panels, this, error, verb, cx).await,
            }
        })
        .detach();
    }
}

/// Reads status, the run's branch and the scope's changes.
async fn reload(this: WeakEntity<SourceControlModel>, cx: &mut AsyncApp) -> gpui::Result<()> {
    let (service, scope) = this.update(cx, |this, cx| {
        this.view.is_loading = true;
        cx.notify();
        (this.panels.source_control.clone(), this.checkout.clone())
    })?;
    let status = service.status(&scope).await.ok();
    let branch = match scope.session_id() {
        Some(session) => service.branch_status(session).await.ok(),
        None => None,
    };
    this.update(cx, |this, cx| {
        this.view.status = status;
        if branch.is_some() || !scope.is_run() {
            this.view.branch = branch;
        }
        cx.notify();
    })?;
    let loaded = load_changes(this.clone(), cx).await;
    this.update(cx, |this, cx| {
        this.view.is_loading = false;
        cx.notify();
    })?;
    loaded
}

async fn load_changes(this: WeakEntity<SourceControlModel>, cx: &mut AsyncApp) -> gpui::Result<()> {
    let (service, scope, base, all) = this.update(cx, |this, _| {
        (
            this.panels.source_control.clone(),
            this.checkout.clone(),
            this.base_ref(),
            this.scope == ChangeScope::All,
        )
    })?;
    // Until the run's target is known no base is correct; hold the request.
    let changes = if all && scope.is_run() && base.is_none() {
        Vec::new()
    } else {
        let base = if all { base } else { None };
        service
            .changes(&scope, base.as_deref())
            .await
            .unwrap_or_default()
    };
    this.update(cx, |this, cx| {
        this.view.changes = changes;
        cx.notify();
    })
}

/// Reports a failed change; when its answer was lost it may have taken effect,
/// so the checkout is read again.
async fn failed(
    panels: &Rc<Panels>,
    this: WeakEntity<SourceControlModel>,
    error: ApiError,
    verb: GitVerb,
    cx: &mut AsyncApp,
) {
    let message = git_error_message(&error.message, verb);
    cx.update(|cx| panels.toast(message, cx));
    if is_outcome_unknown(&error) {
        reload(this, cx).await.ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_view() -> GitView {
        GitView::new(CheckoutScope::Project("project".into()), Mode::List)
    }

    #[test]
    fn the_message_starts_empty() {
        assert_eq!(project_view().commit_message, "");
    }

    #[test]
    fn only_a_landed_commit_empties_the_message() {
        let mut view = project_view();
        view.commit_message = "Fix the greeting".into();
        view.is_committing = true;
        view.finish_commit(false);
        assert_eq!(view.commit_message, "Fix the greeting");
        assert!(!view.is_committing);

        view.is_committing = true;
        view.finish_commit(true);
        assert_eq!(view.commit_message, "");
        assert!(!view.is_committing);
    }
}
