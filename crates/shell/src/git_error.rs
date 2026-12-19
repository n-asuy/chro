//! A failed Git operation as the panels keep and word it.
//!
//! The server names why it refused ([`GitFailure`]); the copy is chosen from
//! that alone. The message is never searched for keywords: it carries HTTP
//! status wording ("409 Conflict") that says nothing about Git.

use server_contract::GitFailure;
use ui_core::i18n::{Locale, TranslationKey as T};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitError {
    /// Why the server refused, when it said.
    pub failure: Option<GitFailure>,
    /// The server's own message, or the whole error when it sent none.
    pub message: String,
}

impl From<&anyhow::Error> for GitError {
    fn from(error: &anyhow::Error) -> Self {
        let refusal = backend_api::backend::refusal(error);
        let message = refusal
            .map(|refusal| refusal.detail.trim())
            .filter(|detail| !detail.is_empty())
            .map_or_else(|| error.to_string(), str::to_owned);
        Self {
            failure: refusal.and_then(|refusal| refusal.git),
            message,
        }
    }
}

impl From<anyhow::Error> for GitError {
    fn from(error: anyhow::Error) -> Self {
        Self::from(&error)
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl GitError {
    /// The folder has no repository at all: a state the panel explains, not
    /// an operation that went wrong.
    pub fn is_missing_repository(&self) -> bool {
        self.failure == Some(GitFailure::NotRepository)
    }
}

/// What to tell the user about a failed operation. `fallback` names the
/// operation when there is nothing more specific to say.
pub fn resolve_git_error(error: &GitError, fallback: &str, locale: Locale) -> String {
    if let Some(failure) = error.failure {
        return locale.original_text(failure_text(failure)).to_owned();
    }
    let message = error.message.trim();
    if message.is_empty() {
        fallback.to_owned()
    } else {
        locale
            .original_text(T::GitErrorWithDetails)
            .replace("{message}", message)
    }
}

const fn failure_text(failure: GitFailure) -> T {
    match failure {
        GitFailure::WorktreeDirty => T::GitWorktreeDirty,
        GitFailure::MergeConflict => T::GitMergeConflict,
        GitFailure::RebaseInProgress => T::GitRebaseInProgress,
        GitFailure::NothingToMerge => T::GitNothingToMerge,
        GitFailure::BranchesDiverged => T::GitBranchesDiverged,
        GitFailure::ForkHasNoCommits => T::GitForkAnchorRebaseBlocked,
        GitFailure::NotRepository => T::GitNotRepository,
        GitFailure::NoUpstream => T::GitNoUpstream,
        GitFailure::PushRejected => T::GitPushRejectedDescription,
        GitFailure::AuthFailed => T::GitAuthFailed,
        GitFailure::PermissionDenied => T::GitPermissionDenied,
        GitFailure::RepositoryNotFound => T::GitRepositoryNotFound,
        GitFailure::RemoteUnreachable => T::GitRemoteAccessFailed,
        GitFailure::Network => T::GitNetworkError,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(failure: GitFailure, message: &str) -> GitError {
        GitError {
            failure: Some(failure),
            message: message.into(),
        }
    }

    fn unnamed(message: &str) -> GitError {
        GitError {
            failure: None,
            message: message.into(),
        }
    }

    #[test]
    fn uncommitted_changes_are_not_reported_as_a_conflict() {
        let error = named(
            GitFailure::WorktreeDirty,
            "run merge failed: 409 Conflict: worktree has uncommitted changes: a.rs",
        );
        assert_eq!(
            resolve_git_error(&error, "Failed to merge changes.", Locale::Ja),
            "コミットされていない変更があります。コミットまたは退避してから、もう一度実行してください。"
        );
        assert_eq!(
            resolve_git_error(&error, "Failed to merge changes.", Locale::En),
            "There are uncommitted changes. Commit or stash them, then try again."
        );
    }

    #[test]
    fn the_copy_follows_the_named_failure_only() {
        assert_eq!(
            resolve_git_error(
                &named(GitFailure::MergeConflict, "pull stopped"),
                "fallback",
                Locale::En
            ),
            "Merge conflict detected. Resolve conflicts and retry."
        );
        assert_eq!(
            resolve_git_error(
                &unnamed("rebase failed: CONFLICT (content): src/lib.rs"),
                "fallback",
                Locale::En
            ),
            "Git error: rebase failed: CONFLICT (content): src/lib.rs"
        );
        assert_eq!(
            resolve_git_error(
                &named(GitFailure::ForkHasNoCommits, ""),
                "リベースに失敗しました。",
                Locale::Ja
            ),
            "このセッションは以前のセッションの続きで、まだ自身のコミットがありません。今リベースすると、続きの起点を捨てるだけになります。先に作業をコミットするか、ベースブランチで新しいセッションを開始してください。"
        );
        assert_eq!(
            resolve_git_error(&unnamed("  "), "Rebase failed.", Locale::En),
            "Rebase failed."
        );
    }

    #[test]
    fn a_failed_call_keeps_the_servers_message_and_failure() {
        let error = anyhow::anyhow!("transport closed");
        assert_eq!(GitError::from(&error), unnamed("transport closed"));
        assert!(named(GitFailure::NotRepository, "x").is_missing_repository());
        assert!(!unnamed("fatal: not a git repository").is_missing_repository());
    }
}
