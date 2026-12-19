use super::backend::Backend;

use crate::review_state::ReviewSnapshot;

use super::ReviewAction;

/// One review refresh. Without `include_diffs` it skips the working and
/// branch diffs and marks the snapshot so the store keeps the last ones.
pub(super) async fn load_review_snapshot(
    client: &Backend,
    scope: backend_protocol::GitScope,
    include_diffs: bool,
) -> anyhow::Result<ReviewSnapshot> {
    let status = client.git_status(scope);
    let decorated = client.git_decorated_tree(scope);
    let working_query = backend_protocol::DiffQuery::default();
    let working = async {
        if include_diffs {
            client.git_diff(scope, &working_query).await.map(Some)
        } else {
            Ok(None)
        }
    };
    let branch_status = async {
        match scope {
            backend_protocol::GitScope::Run(run_id) => {
                client.run_branch_status(run_id).await.map(Some)
            }
            backend_protocol::GitScope::Project(_) => Ok(None),
        }
    };
    let branches = client.git_branches(scope);
    let (status, decorated, working, branch_status, branches) =
        futures::join!(status, decorated, working, branch_status, branches);

    let mut snapshot = ReviewSnapshot::default();
    match status {
        Ok(status) => snapshot.status = Some(status),
        Err(error) => snapshot.record_failure("Git status", error.into()),
    }
    match decorated {
        Ok(decorated) => snapshot.decorated_tree = Some(decorated),
        Err(error) => snapshot.record_failure("Changed files tree", error.into()),
    }
    match working {
        Ok(Some(diffs)) => snapshot.working_diffs = diffs.diffs,
        Ok(None) => snapshot.diffs_omitted = true,
        Err(error) => snapshot.record_failure("Working diff", error.into()),
    }
    match branch_status {
        Ok(status) => snapshot.branch_status = status,
        Err(error) => snapshot.record_failure("Branch status", error.into()),
    }
    match branches {
        Ok(branches) => {
            // Authoritative for project scope: this endpoint reports a folder
            // without a repository as data rather than as a failure.
            if matches!(scope, backend_protocol::GitScope::Project(_)) {
                snapshot.repository_missing |= !branches.is_repository;
            }
            snapshot.default_branch = branches.default_branch;
            snapshot.branches = branches.branches;
        }
        Err(error) => snapshot.record_failure("Branches", error.into()),
    }

    snapshot.base_branch = match scope {
        backend_protocol::GitScope::Project(_) => snapshot.default_branch.clone().or_else(|| {
            snapshot
                .status
                .as_ref()
                .and_then(|status| status.current_branch.clone())
        }),
        backend_protocol::GitScope::Run(_) => snapshot
            .branch_status
            .as_ref()
            .and_then(|status| status.target_branch.clone()),
    };
    if let Some(base) = snapshot.base_branch.clone().filter(|_| include_diffs) {
        match client
            .git_diff(scope, &backend_protocol::DiffQuery { base: Some(base) })
            .await
        {
            Ok(diffs) => snapshot.all_diffs = diffs.diffs,
            Err(error) => snapshot.record_failure("Branch diff", error.into()),
        }
    }
    Ok(snapshot)
}

pub(super) async fn execute_review_action(
    client: &Backend,
    scope: backend_protocol::GitScope,
    action: ReviewAction,
) -> anyhow::Result<()> {
    match action {
        ReviewAction::Stage(paths) => {
            client.git_stage(scope, paths).await?;
        }
        ReviewAction::Unstage(paths) => {
            client.git_unstage(scope, paths).await?;
        }
        ReviewAction::Commit(message) => {
            if message.trim().is_empty() {
                anyhow::bail!("Commit message cannot be empty");
            }
            client.git_commit(scope, message).await?;
        }
        ReviewAction::Push => {
            client.git_push(scope).await?;
        }
        ReviewAction::Pull => {
            client.git_pull(scope).await?;
        }
        ReviewAction::DiscardAll => {
            client.git_discard_all(scope).await?;
        }
        ReviewAction::DiscardFiles(paths) => {
            client.git_discard_files(scope, paths).await?;
        }
        ReviewAction::MergeRun { commit_message } => {
            let backend_protocol::GitScope::Run(run_id) = scope else {
                anyhow::bail!("Merge requires a run worktree scope");
            };
            client
                .merge_run(
                    run_id,
                    &backend_protocol::MergeTaskRunRequest { commit_message },
                )
                .await?;
        }
        ReviewAction::RebaseRun {
            new_base_branch,
            old_base_branch,
        } => {
            let backend_protocol::GitScope::Run(run_id) = scope else {
                anyhow::bail!("Rebase requires a run worktree scope");
            };
            client
                .rebase_run(
                    run_id,
                    &backend_protocol::RebaseTaskRunRequest {
                        new_base_branch,
                        old_base_branch,
                    },
                )
                .await?;
        }
        ReviewAction::ChangeTarget(target_branch) => {
            let backend_protocol::GitScope::Run(run_id) = scope else {
                anyhow::bail!("Changing the target requires a run worktree scope");
            };
            client
                .update_task_run_git(
                    run_id,
                    &backend_protocol::UpdateGitRequest {
                        branch: None,
                        target_branch: Some(target_branch),
                        container_ref: None,
                        workspace_path: None,
                    },
                )
                .await?;
        }
        ReviewAction::AbortConflicts => {
            let backend_protocol::GitScope::Run(run_id) = scope else {
                anyhow::bail!("Conflict abort requires a run worktree scope");
            };
            client.abort_run_conflicts(run_id).await?;
        }
    }
    Ok(())
}
