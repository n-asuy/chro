//! Actionable Git error projection shared by every native Git verb.
//!
//! Matcher order and English copy mirror the pinned renderer's
//! `src/lib/git-error.ts`; copy is projected through the selected catalog
//! without changing classification semantics.

use ui_core::i18n::{Locale, TranslationKey as T};

/// A scope whose folder has no repository at all. Shared by the display
/// matcher and by callers that classify the failure instead of showing it.
const MISSING_REPOSITORY_HINT: &str = "not a git repository";

const PUSH_REJECT_HINTS: [&str; 5] = [
    "fetch first",
    "non-fast-forward",
    "remote contains work",
    "failed to push some refs",
    "rejected",
];

fn normalize(message: &str) -> &str {
    let message = message.trim();
    const PREFIX: &str = "bad request:";
    if message
        .get(..PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
    {
        message[PREFIX.len()..].trim()
    } else {
        message
    }
}

/// Whether a Git failure means the scope simply has no repository, rather than
/// an operation having gone wrong. Panels render an explanatory empty state for
/// this instead of an error.
pub fn is_missing_repository(message: &str) -> bool {
    normalize(message)
        .to_lowercase()
        .contains(MISSING_REPOSITORY_HINT)
}

pub fn resolve_git_error(message: &str, fallback: &str, locale: Locale) -> String {
    let normalized = normalize(message);
    let lower = normalized.to_lowercase();

    if lower.contains("git push") && PUSH_REJECT_HINTS.iter().any(|hint| lower.contains(hint)) {
        return locale.original_text(T::GitPushRejectedDescription).into();
    }

    let mapped =
        if lower.contains("authentication failed") || lower.contains("could not read username") {
            Some(T::GitAuthFailed)
        } else if lower.contains("permission denied") || lower.contains("publickey") {
            Some(T::GitPermissionDenied)
        } else if lower.contains("repository not found") {
            Some(T::GitRepositoryNotFound)
        } else if lower.contains("could not read from remote repository")
            || lower.contains("no such remote")
        {
            Some(T::GitRemoteAccessFailed)
        } else if lower.contains("no upstream")
            || lower.contains("set upstream")
            || lower.contains("@{u}")
        {
            Some(T::GitNoUpstream)
        } else if lower.contains("nothing to merge") {
            // Must precede the broad conflict matcher: server detail can mention
            // conflicts even when the branch is already contained by its base.
            Some(T::GitNothingToMerge)
        } else if lower.contains("no commits of its own yet") {
            Some(T::GitForkAnchorRebaseBlocked)
        } else if lower.contains("merge conflict")
            || lower.contains("rebase conflict")
            || lower.contains("conflict")
        {
            Some(T::GitMergeConflict)
        } else if lower.contains("rebase in progress") {
            Some(T::GitRebaseInProgress)
        } else if lower.contains(MISSING_REPOSITORY_HINT) {
            Some(T::GitNotRepository)
        } else if lower.contains("could not resolve host")
            || lower.contains("failed to connect")
            || lower.contains("connection timed out")
            || lower.contains("unable to access")
        {
            Some(T::GitNetworkError)
        } else if lower.contains("local changes would be overwritten") {
            Some(T::GitLocalChanges)
        } else {
            None
        };

    mapped
        .map(|key| locale.original_text(key).to_string())
        .unwrap_or_else(|| {
            if normalized.is_empty() {
                fallback.to_string()
            } else {
                locale
                    .original_text(T::GitErrorWithDetails)
                    .replace("{message}", normalized)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_push_wins_before_generic_matchers() {
        assert_eq!(
            resolve_git_error(
                "git push failed: Updates were rejected because the remote contains work",
                "Failed to push.",
                Locale::En,
            ),
            "Remote has new changes. Pull before pushing."
        );
    }

    #[test]
    fn nothing_to_merge_wins_before_the_conflict_matcher() {
        assert_eq!(
            resolve_git_error(
                "nothing to merge: no changes remain after conflict resolution",
                "Failed to merge changes.",
                Locale::En,
            ),
            "Already up to date. This branch has no changes left to merge."
        );
    }

    #[test]
    fn fork_anchor_rebase_refusal_has_actionable_copy() {
        assert_eq!(
            resolve_git_error(
                "bad request: this session was forked from an earlier point and has no commits of its own yet",
                "Rebase failed.",
                Locale::En,
            ),
            "This session continues an earlier one and has no commits of its own yet. \
             Rebasing now would only drop the point it continues from. Commit its work first, \
             or start a new session on the base branch."
        );
    }

    #[test]
    fn fork_anchor_rebase_refusal_uses_the_selected_locale() {
        assert_eq!(
            resolve_git_error(
                "bad request: no commits of its own yet",
                "リベースに失敗しました。",
                Locale::Ja,
            ),
            "このセッションは以前のセッションの続きで、まだ自身のコミットがありません。今リベースすると、続きの起点を捨てるだけになります。先に作業をコミットするか、ベースブランチで新しいセッションを開始してください。"
        );
    }

    #[test]
    fn missing_repository_is_recognized_through_transport_noise() {
        assert!(is_missing_repository(
            "git status failed: 400 Bad Request: bad request: git command failed: \
             fatal: not a git repository (or any of the parent directories): .git"
        ));
        assert!(!is_missing_repository("bad request: rebase in progress"));
    }

    #[test]
    fn known_errors_map_and_unknown_detail_survives() {
        assert_eq!(
            resolve_git_error("CONFLICT (content): src/lib.rs", "fallback", Locale::En),
            "Merge conflict detected. Resolve conflicts and retry."
        );
        assert_eq!(
            resolve_git_error("bad request: rebase in progress", "fallback", Locale::En),
            "Rebase in progress. Resolve or abort before retrying."
        );
        assert_eq!(
            resolve_git_error(
                "bad request: refusing to merge unrelated histories",
                "fallback",
                Locale::En,
            ),
            "Git error: refusing to merge unrelated histories"
        );
        assert_eq!(
            resolve_git_error("", "Rebase failed.", Locale::En),
            "Rebase failed."
        );
    }
}
