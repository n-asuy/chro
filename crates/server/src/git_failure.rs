//! Names why a Git operation was refused, where the error is still typed.
//!
//! Clients pick their copy from the returned [`GitFailure`]. Only the server
//! sees Git's own error before HTTP status wording and transport context are
//! added to it, so this is the one place a failure is classified.

use git::{GitCliError, GitServiceError};
use server_contract::GitFailure;

/// Phrases Git's command line prints for each failure, checked in order: the
/// remote rules come before the generic "unable to access" network phrase that
/// Git also prints beside an authentication or permission failure.
const COMMAND_LINE_RULES: &[(GitFailure, &[&str])] = &[
    (GitFailure::NotRepository, &["not a git repository"]),
    (
        GitFailure::WorktreeDirty,
        &[
            "would be overwritten by",
            "commit your changes or stash them",
            "you have unstaged changes",
            "your index contains uncommitted changes",
        ],
    ),
    (
        GitFailure::RebaseInProgress,
        &["rebase-merge directory", "rebase-apply directory"],
    ),
    (
        GitFailure::NoUpstream,
        &["no tracking information", "has no upstream branch"],
    ),
    (
        GitFailure::PushRejected,
        &["[rejected]", "non-fast-forward", "(fetch first)"],
    ),
    (
        GitFailure::AuthFailed,
        &["authentication failed", "could not read username"],
    ),
    (GitFailure::PermissionDenied, &["permission denied"]),
    (GitFailure::RepositoryNotFound, &["repository not found"]),
    (
        GitFailure::RemoteUnreachable,
        &[
            "no such remote",
            "does not appear to be a git repository",
            "could not read from remote repository",
        ],
    ),
    (
        GitFailure::Network,
        &[
            "could not resolve host",
            "failed to connect",
            "connection timed out",
            "connection refused",
            "unable to access",
        ],
    ),
];

pub(crate) fn classify(error: &GitServiceError) -> Option<GitFailure> {
    match error {
        GitServiceError::WorktreeDirty(..) => Some(GitFailure::WorktreeDirty),
        GitServiceError::MergeConflicts(_) => Some(GitFailure::MergeConflict),
        GitServiceError::RebaseInProgress
        | GitServiceError::GitCLI(GitCliError::RebaseInProgress) => {
            Some(GitFailure::RebaseInProgress)
        }
        GitServiceError::NothingToMerge(_) => Some(GitFailure::NothingToMerge),
        GitServiceError::BranchesDiverged(_) => Some(GitFailure::BranchesDiverged),
        GitServiceError::GitCLI(GitCliError::AuthFailed(_)) => Some(GitFailure::AuthFailed),
        GitServiceError::GitCLI(GitCliError::PushRejected(_)) => Some(GitFailure::PushRejected),
        GitServiceError::GitCLI(GitCliError::CommandFailed(detail)) => {
            classify_command_line(detail)
        }
        error if error.is_missing_repository() => Some(GitFailure::NotRepository),
        _ => None,
    }
}

fn classify_command_line(detail: &str) -> Option<GitFailure> {
    let detail = detail.to_lowercase();
    COMMAND_LINE_RULES
        .iter()
        .find(|(_, phrases)| phrases.iter().any(|phrase| detail.contains(phrase)))
        .map(|(failure, _)| *failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_line(detail: &str) -> Option<GitFailure> {
        classify(&GitServiceError::GitCLI(GitCliError::CommandFailed(
            detail.into(),
        )))
    }

    #[test]
    fn typed_refusals_keep_their_meaning() {
        assert_eq!(
            classify(&GitServiceError::WorktreeDirty(
                "worktree".into(),
                "uncommitted changes in tracked file: a.rs".into(),
            )),
            Some(GitFailure::WorktreeDirty)
        );
        assert_eq!(
            classify(&GitServiceError::MergeConflicts("conflict in a.rs".into())),
            Some(GitFailure::MergeConflict)
        );
        assert_eq!(
            classify(&GitServiceError::NothingToMerge(
                "no changes remain after conflict resolution".into()
            )),
            Some(GitFailure::NothingToMerge)
        );
        assert_eq!(
            classify(&GitServiceError::GitCLI(GitCliError::RebaseInProgress)),
            Some(GitFailure::RebaseInProgress)
        );
        assert_eq!(
            classify(&GitServiceError::InvalidRepository("Rebase failed".into())),
            None
        );
    }

    #[test]
    fn a_pull_over_uncommitted_edits_is_a_dirty_worktree_not_a_conflict() {
        assert_eq!(
            command_line(
                "From /tmp/origin\n   5e80e36..8dc4cb1  main       -> origin/main\n\
                 error: Your local changes to the following files would be overwritten by merge:\n\
                 \tf\nPlease commit your changes or stash them before you merge.\nAborting"
            ),
            Some(GitFailure::WorktreeDirty)
        );
        assert_eq!(
            command_line(
                "error: cannot pull with rebase: You have unstaged changes.\n\
                 error: Please commit or stash them."
            ),
            Some(GitFailure::WorktreeDirty)
        );
    }

    #[test]
    fn remote_refusals_are_told_apart() {
        assert_eq!(
            command_line(
                " ! [rejected]        main -> main (non-fast-forward)\n\
                 error: failed to push some refs to 'origin'"
            ),
            Some(GitFailure::PushRejected)
        );
        assert_eq!(
            command_line(
                "remote: Invalid username or password.\n\
                 fatal: Authentication failed for 'https://example.com/repo.git/'"
            ),
            Some(GitFailure::AuthFailed)
        );
        assert_eq!(
            command_line(
                "git@example.com: Permission denied (publickey).\n\
                 fatal: Could not read from remote repository."
            ),
            Some(GitFailure::PermissionDenied)
        );
        assert_eq!(
            command_line(
                "ERROR: Repository not found.\nfatal: Could not read from remote repository."
            ),
            Some(GitFailure::RepositoryNotFound)
        );
        assert_eq!(
            command_line(
                "fatal: unable to access 'https://example.com/repo.git/': \
                 Could not resolve host: example.com"
            ),
            Some(GitFailure::Network)
        );
        assert_eq!(
            command_line(
                "There is no tracking information for the current branch.\n\
                 Please specify which branch you want to merge with."
            ),
            Some(GitFailure::NoUpstream)
        );
        assert_eq!(
            command_line("fatal: not a git repository (or any of the parent directories): .git"),
            Some(GitFailure::NotRepository)
        );
        assert_eq!(
            command_line("fatal: refusing to merge unrelated histories"),
            None
        );
    }
}
