use server_contract::{GitStateKind, RepoEventPayload};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoEventStreamEvent {
    /// A socket opened. `reconnected` is false only for the first successful
    /// connection; reconnects require an unconditional consumer refresh.
    Connected {
        reconnected: bool,
    },
    Event(RepoEventPayload),
    /// Diagnostic lifecycle state. Reconnection remains internal.
    Disconnected(String),
}

/// The kinds that change a worktree's status and its diff against HEAD.
pub const WORKING_TREE_GIT_KINDS: [GitStateKind; 3] = [
    GitStateKind::HeadMoved,
    GitStateKind::IndexChanged,
    GitStateKind::OperationChanged,
];

/// Which repository notifications a consumer depends on.
pub struct RepoEventFilter<'a> {
    pub files: bool,
    pub git: bool,
    /// For the git channel: which kinds matter. `None` = all.
    pub git_kinds: Option<&'a [GitStateKind]>,
    /// For `RefsChanged`: which full ref names matter. `None` = all.
    pub ref_filter: Option<&'a dyn Fn(&str) -> bool>,
}

/// Whether a notification can change what the consumer shows. A resync, a
/// files batch without paths, a ref change without names and a git kind this
/// build does not know all match.
pub fn repo_event_matches(payload: &RepoEventPayload, filter: &RepoEventFilter<'_>) -> bool {
    match payload {
        RepoEventPayload::Resync => true,
        RepoEventPayload::Files { .. } => filter.files,
        RepoEventPayload::Git { kinds, refs } => {
            filter.git
                && kinds.iter().any(|kind| {
                    let wanted = *kind == GitStateKind::Unknown
                        || filter.git_kinds.is_none_or(|wanted| wanted.contains(kind));
                    if !wanted {
                        return false;
                    }
                    match (kind, filter.ref_filter, refs) {
                        (GitStateKind::RefsChanged, Some(accepts), Some(refs)) => {
                            refs.iter().any(|name| accepts(name))
                        }
                        _ => true,
                    }
                })
        }
    }
}

/// Remote-tracking refs: the candidates for a branch's upstream.
pub fn is_remote_tracking_ref(name: &str) -> bool {
    name.starts_with("refs/remotes/")
}

/// Whether `name` is what the branch `branch` resolves to: the local branch
/// (`refs/heads/<branch>`), a remote-tracking ref spelled with its remote
/// (`origin/main` is `refs/remotes/origin/main`), or that branch on any
/// remote (`refs/remotes/<remote>/<branch>`).
pub fn ref_names_branch(name: &str, branch: &str) -> bool {
    if name.strip_prefix("refs/heads/") == Some(branch)
        || name.strip_prefix("refs/remotes/") == Some(branch)
    {
        return true;
    }
    name.strip_prefix("refs/remotes/")
        .and_then(|remote_and_branch| remote_and_branch.split_once('/'))
        .is_some_and(|(remote, rest)| !remote.is_empty() && rest == branch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(kinds: &[GitStateKind], refs: Option<&[&str]>) -> RepoEventPayload {
        RepoEventPayload::Git {
            kinds: kinds.to_vec(),
            refs: refs.map(|refs| refs.iter().map(|name| (*name).to_owned()).collect()),
        }
    }

    fn filter<'a>(
        git_kinds: Option<&'a [GitStateKind]>,
        ref_filter: Option<&'a dyn Fn(&str) -> bool>,
    ) -> RepoEventFilter<'a> {
        RepoEventFilter {
            files: false,
            git: true,
            git_kinds,
            ref_filter,
        }
    }

    #[test]
    fn a_ref_change_matches_only_refs_the_filter_accepts() {
        let main = |name: &str| name == "refs/heads/main";
        let kinds = [GitStateKind::HeadMoved, GitStateKind::RefsChanged];
        let config = filter(Some(&kinds), Some(&main));
        assert!(!repo_event_matches(
            &git(&[GitStateKind::RefsChanged], Some(&["refs/heads/ch/a1"])),
            &config
        ));
        assert!(repo_event_matches(
            &git(
                &[GitStateKind::RefsChanged],
                Some(&["refs/heads/ch/a1", "refs/heads/main"])
            ),
            &config
        ));
    }

    #[test]
    fn omitted_refs_may_match_any_ref_and_the_filter_applies_to_ref_changes_only() {
        let none = |_: &str| false;
        let config = filter(None, Some(&none));
        assert!(repo_event_matches(
            &git(&[GitStateKind::RefsChanged], None),
            &config
        ));
        assert!(repo_event_matches(
            &git(
                &[GitStateKind::HeadMoved, GitStateKind::RefsChanged],
                Some(&["refs/heads/main"])
            ),
            &config
        ));
    }

    #[test]
    fn working_tree_consumers_stay_quiet_when_another_branch_moves() {
        let config = filter(Some(&WORKING_TREE_GIT_KINDS), None);
        assert!(!repo_event_matches(
            &git(&[GitStateKind::RefsChanged], Some(&["refs/heads/ch/a1"])),
            &config
        ));
        for kind in WORKING_TREE_GIT_KINDS {
            assert!(repo_event_matches(&git(&[kind], None), &config));
        }
        assert!(
            repo_event_matches(&git(&[GitStateKind::Unknown], None), &config),
            "a kind from a newer server may matter"
        );
        assert!(repo_event_matches(&RepoEventPayload::Resync, &config));
        assert!(!repo_event_matches(
            &RepoEventPayload::Files { paths: None },
            &config
        ));
    }

    #[test]
    fn a_branch_is_named_by_its_local_or_remote_tracking_ref() {
        assert!(ref_names_branch("refs/heads/main", "main"));
        assert!(ref_names_branch("refs/remotes/origin/main", "main"));
        assert!(ref_names_branch("refs/remotes/origin/main", "origin/main"));
        assert!(!ref_names_branch("refs/heads/feature/main", "main"));
        assert!(!ref_names_branch(
            "refs/remotes/origin/feature/main",
            "main"
        ));
        assert!(!ref_names_branch("refs/heads/ch/a1", "main"));
        assert!(!ref_names_branch("refs/tags/main", "main"));
        assert!(is_remote_tracking_ref("refs/remotes/origin/main"));
        assert!(!is_remote_tracking_ref("refs/heads/main"));
    }
}
