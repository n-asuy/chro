//! With "Auto-archive after PR merge" on, a session whose work merges is
//! archived and loses its worktree, unless the worktree holds something that
//! exists nowhere else or is still in use. The branch stays, and restoring
//! the session rebuilds the worktree on the next send.

#[cfg(unix)]
use std::path::Path;
use std::{path::PathBuf, time::Duration};

#[cfg(unix)]
use db::models::TaskMerge;
use db::models::{ProjectRecord, TaskRecord, TaskRun};
use db::types::{ArchiveReason, MergeStatus, RunStatus, TaskStatus};
#[cfg(unix)]
use local_runtime::GhCli;
use local_runtime::{KeepReason, LocalRuntime, MergeArchiveOutcome};
use runtime::{Runtime, TaskService};
use uuid::Uuid;

use super::support::git;

struct Fixture {
    temp: tempfile::TempDir,
    runtime: LocalRuntime,
    repo: PathBuf,
    project: ProjectRecord,
}

impl Fixture {
    async fn new(auto_archive: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        super::support::configure(&temp);
        let repo = temp.path().join("repo");
        super::support::init_repo(&repo);
        std::fs::write(repo.join("README.md"), "hello").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);
        let runtime = super::support::bootstrap_runtime(&temp).await;
        runtime
            .update_config(|config| config.auto_archive_after_merge = auto_archive)
            .await
            .unwrap();
        let project = ProjectRecord::ensure_with_name_hint(
            runtime.db().pool(),
            repo.to_string_lossy().as_ref(),
            None,
        )
        .await
        .unwrap();
        Self {
            temp,
            runtime,
            repo,
            project,
        }
    }

    /// A session with one committed change in its own worktree on `branch`,
    /// and one run in `status` targeting `main`.
    async fn session(&self, branch: &str, status: RunStatus) -> (TaskRecord, TaskRun, PathBuf) {
        let worktree = self.temp.path().join("worktrees").join(branch);
        git(
            &self.repo,
            &["worktree", "add", "-b", branch, worktree.to_str().unwrap()],
        );
        std::fs::write(worktree.join("work.md"), format!("{branch}\n")).unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-m", "work"]);

        let pool = self.runtime.db().pool();
        let path = worktree.to_string_lossy().into_owned();
        let mut task = TaskRecord::new(self.project.id, branch, None);
        task.branch = Some(branch.into());
        task.worktree_path = Some(path.clone());
        task.insert(pool).await.unwrap();
        let mut run = TaskRun::new_local(task.id, None);
        run.branch_name = Some(branch.into());
        run.target_branch = Some("main".into());
        run.container_ref = Some(path.clone());
        run.workspace_path = Some(path);
        run.status = status;
        run.insert(pool).await.unwrap();
        (task, run, worktree)
    }

    async fn task(&self, task_id: Uuid) -> TaskRecord {
        TaskRecord::get(self.runtime.db().pool(), task_id)
            .await
            .unwrap()
    }

    async fn archive_merged(&self, task_id: Uuid) -> MergeArchiveOutcome {
        self.runtime
            .merge_auto_archive()
            .archive_merged(&self.runtime, task_id)
            .await
            .unwrap()
    }

    /// Wait for the archive a merge started in the background to finish.
    async fn settled(&self, task_id: Uuid, done: impl Fn(&TaskRecord) -> bool) -> TaskRecord {
        for _ in 0..200 {
            let task = self.task(task_id).await;
            if done(&task) {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the session never settled: {:?}", self.task(task_id).await);
    }
}

fn kept(outcome: MergeArchiveOutcome) -> Vec<KeepReason> {
    match outcome {
        MergeArchiveOutcome::Archived { removed, kept } => {
            assert!(removed.is_empty(), "nothing may be removed: {removed:?}");
            kept.into_iter().map(|(_, reason)| reason).collect()
        }
        other => panic!("expected an archive, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chro_merge_archives_the_session_and_removes_its_worktree() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, run, tree) = fixture.session("ch/merged", RunStatus::Completed).await;

    TaskService::new(&fixture.runtime)
        .merge_task_run(run.id, None)
        .await
        .unwrap();

    let archived = fixture.settled(task.id, |task| task.worktree_deleted).await;
    assert_eq!(archived.status, TaskStatus::Cancelled);
    assert!(archived.archived_at.is_some());
    assert_eq!(archived.archive_reason, Some(ArchiveReason::Merged));
    assert_eq!(archived.merge_state, Some(MergeStatus::Merged));
    assert!(!tree.exists(), "the worktree is removed");
    git(&fixture.repo, &["rev-parse", "--verify", "ch/merged"]);
    let pool = fixture.runtime.db().pool();
    assert!(TaskRun::get(pool, run.id).await.unwrap().worktree_deleted);

    // Undo: restore and send, and the worktree comes back from the branch.
    let service = TaskService::new(&fixture.runtime);
    let restored = service
        .update_task_status(task.id, TaskStatus::Completed)
        .await
        .unwrap();
    assert_eq!(restored.archive_reason, None);
    let run = TaskRun::get(pool, run.id).await.unwrap();
    let rebuilt = service
        .ensure_run_workspace(&run, &fixture.project)
        .await
        .unwrap();
    assert!(rebuilt.join("work.md").exists(), "committed work is back");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_setting_off_a_merge_changes_nothing() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(false).await;
    let (task, run, tree) = fixture.session("ch/off", RunStatus::Completed).await;

    TaskService::new(&fixture.runtime)
        .merge_task_run(run.id, None)
        .await
        .unwrap();
    assert_eq!(
        fixture.archive_merged(task.id).await,
        MergeArchiveOutcome::Disabled
    );

    let after = fixture.task(task.id).await;
    assert_eq!(after.status, TaskStatus::Completed);
    assert_eq!(after.archived_at, None);
    assert_eq!(after.merge_state, Some(MergeStatus::Merged));
    assert!(tree.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_with_a_running_run_is_left_alone() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/running", RunStatus::Running).await;

    assert_eq!(
        fixture.archive_merged(task.id).await,
        MergeArchiveOutcome::Running
    );
    assert_eq!(fixture.task(task.id).await.archived_at, None);
    assert!(tree.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn uncommitted_changes_keep_the_worktree() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/dirty", RunStatus::Completed).await;
    std::fs::write(tree.join("notes.md"), "not committed").unwrap();

    let reasons = kept(fixture.archive_merged(task.id).await);

    assert_eq!(reasons, vec![KeepReason::UncommittedChanges { files: 1 }]);
    assert!(tree.join("notes.md").exists());
    assert_eq!(fixture.task(task.id).await.status, TaskStatus::Cancelled);
}

#[tokio::test(flavor = "multi_thread")]
async fn ignored_files_keep_the_worktree_but_build_output_and_finder_files_do_not() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (with_env, _, env_tree) = fixture.session("ch/env", RunStatus::Completed).await;
    std::fs::write(env_tree.join(".env"), "TOKEN=1").unwrap();
    let (with_deps, _, deps_tree) = fixture.session("ch/deps", RunStatus::Completed).await;
    std::fs::create_dir_all(deps_tree.join("node_modules/pkg")).unwrap();
    std::fs::write(deps_tree.join("node_modules/pkg/index.js"), "x").unwrap();
    // Not ignored here, so untracked: Finder metadata still does not count.
    std::fs::write(deps_tree.join(".DS_Store"), "x").unwrap();
    std::fs::create_dir_all(deps_tree.join("docs")).unwrap();
    std::fs::write(deps_tree.join("docs/.DS_Store"), "x").unwrap();

    let reasons = kept(fixture.archive_merged(with_env.id).await);
    assert_eq!(
        reasons,
        vec![KeepReason::IgnoredFiles {
            files: 1,
            examples: vec![".env".into()],
        }]
    );
    assert!(env_tree.join(".env").exists());

    let MergeArchiveOutcome::Archived { removed, kept } =
        fixture.archive_merged(with_deps.id).await
    else {
        panic!("expected an archive");
    };
    assert!(kept.is_empty(), "{kept:?}");
    assert_eq!(removed, vec![deps_tree.to_string_lossy().into_owned()]);
    assert!(!deps_tree.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_git_status_keeps_the_worktree() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/broken", RunStatus::Completed).await;
    std::fs::write(tree.join(".git"), "gitdir: /nonexistent/worktree\n").unwrap();

    let reasons = kept(fixture.archive_merged(task.id).await);

    assert_eq!(reasons, vec![KeepReason::GitStatusUnavailable]);
    assert!(tree.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_another_live_session_uses_stays() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/shared", RunStatus::Completed).await;
    let mut other = TaskRecord::new(fixture.project.id, "other", None);
    other.worktree_path = Some(tree.to_string_lossy().into_owned());
    other.insert(fixture.runtime.db().pool()).await.unwrap();

    let reasons = kept(fixture.archive_merged(task.id).await);

    assert_eq!(reasons, vec![KeepReason::InUseBySession]);
    assert!(tree.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_a_process_works_in_stays() {
    use std::io::{Read, Write};
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/busy", RunStatus::Completed).await;
    let mut process = process::std_command("cat")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .current_dir(&tree)
        .spawn()
        .unwrap();
    process
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"ready\n")
        .unwrap();
    let mut ready = [0; 6];
    process
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();

    let reasons = kept(fixture.archive_merged(task.id).await);
    let _ = process.kill();
    let _ = process.wait();

    let [KeepReason::ProcessesRunning { processes }] = reasons.as_slice() else {
        panic!("expected processes, got {reasons:?}");
    };
    assert!(
        processes.iter().any(|p| p.starts_with("cat")),
        "{processes:?}"
    );
    assert!(tree.exists());
}

/// The archive limit keeps a worktree with ignored files too.
#[tokio::test(flavor = "multi_thread")]
async fn the_archive_limit_keeps_a_worktree_with_ignored_files() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(false).await;
    let (task, _, tree) = fixture.session("ch/limit-env", RunStatus::Completed).await;
    std::fs::write(tree.join(".env"), "TOKEN=1").unwrap();
    TaskService::new(&fixture.runtime)
        .update_task_status(task.id, TaskStatus::Cancelled)
        .await
        .unwrap();

    let report = fixture
        .runtime
        .archived_worktree_limit()
        .run(&fixture.runtime, Some(1))
        .await
        .unwrap();

    assert!(report.removed.is_empty());
    assert_eq!(
        report.kept[0].reason,
        KeepReason::IgnoredFiles {
            files: 1,
            examples: vec![".env".into()],
        }
    );
    assert!(tree.join(".env").exists());
}

/// The archive limit does not keep a worktree for an untracked `.DS_Store`.
#[tokio::test(flavor = "multi_thread")]
async fn the_archive_limit_removes_a_worktree_with_only_finder_files() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(false).await;
    let (task, _, tree) = fixture.session("ch/limit-ds", RunStatus::Completed).await;
    std::fs::write(tree.join(".DS_Store"), "x").unwrap();
    TaskService::new(&fixture.runtime)
        .update_task_status(task.id, TaskStatus::Cancelled)
        .await
        .unwrap();

    let report = fixture
        .runtime
        .archived_worktree_limit()
        .run(&fixture.runtime, Some(1))
        .await
        .unwrap();

    assert!(report.kept.is_empty(), "{:?}", report.kept);
    assert_eq!(report.removed.len(), 1);
    assert!(!tree.exists());
}

/// A stand-in `gh`: `pr view` prints whatever `state_file` holds, and
/// `pr list` prints whatever `list_file` next to it holds.
#[cfg(unix)]
fn fake_gh(dir: &Path, state_file: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let gh = dir.join("gh");
    std::fs::write(
        &gh,
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n  \"pr view\") cat '{}' ;;\n  \"pr list\") [ \"$3 $4 $5 $6\" = \"--head $FAKE_BRANCH --state all\" ] || exit 4; cat '{}' ;;\n  *) exit 2 ;;\nesac\n",
            state_file.display(),
            dir.join("pr-list.json").display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    gh
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_pull_request_poller_archives_a_session_once_its_pull_request_merges() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/pr", RunStatus::Completed).await;
    let pool = fixture.runtime.db().pool();
    let pr = TaskMerge::create_pr(pool, task.id, "main", 12, "https://github.com/o/r/pull/12")
        .await
        .unwrap();
    assert_eq!(
        fixture.task(task.id).await.merge_state,
        Some(MergeStatus::Open)
    );

    let state = fixture.temp.path().join("pr-state.json");
    let gh = GhCli::with_program(fake_gh(fixture.temp.path(), &state));
    let poller = fixture.runtime.merge_auto_archive();

    std::fs::write(&state, r#"{"state":"OPEN","mergeCommit":null}"#).unwrap();
    assert_eq!(
        poller
            .poll_pull_requests(&fixture.runtime, &gh)
            .await
            .unwrap(),
        1,
        "an open pull request stays watched"
    );
    assert_eq!(fixture.task(task.id).await.archived_at, None);

    std::fs::write(
        &state,
        r#"{"state":"MERGED","mergeCommit":{"oid":"0123abcd"}}"#,
    )
    .unwrap();
    assert_eq!(
        poller
            .poll_pull_requests(&fixture.runtime, &gh)
            .await
            .unwrap(),
        0
    );
    let merge = TaskMerge::find_by_id(pool, pr.id).await.unwrap().unwrap();
    assert_eq!(merge.pr_status, Some(MergeStatus::Merged));
    assert_eq!(merge.pr_merge_commit_sha.as_deref(), Some("0123abcd"));

    let archived = fixture.settled(task.id, |task| task.worktree_deleted).await;
    assert_eq!(archived.archive_reason, Some(ArchiveReason::Merged));
    assert_eq!(archived.merge_state, Some(MergeStatus::Merged));
    assert!(!tree.exists());
    assert!(TaskMerge::open_pull_requests(pool)
        .await
        .unwrap()
        .is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_pull_request_stops_being_watched_without_an_archive() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, tree) = fixture.session("ch/closed", RunStatus::Completed).await;
    let pool = fixture.runtime.db().pool();
    TaskMerge::create_pr(pool, task.id, "main", 3, "https://github.com/o/r/pull/3")
        .await
        .unwrap();
    let state = fixture.temp.path().join("pr-state.json");
    std::fs::write(&state, r#"{"state":"CLOSED","mergeCommit":null}"#).unwrap();
    let gh = GhCli::with_program(fake_gh(fixture.temp.path(), &state));

    let open = fixture
        .runtime
        .merge_auto_archive()
        .poll_pull_requests(&fixture.runtime, &gh)
        .await
        .unwrap();

    assert_eq!(open, 0);
    let after = fixture.task(task.id).await;
    assert_eq!(after.merge_state, None);
    assert_eq!(after.archived_at, None);
    assert!(tree.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_failing_gh_keeps_the_pull_request_watched() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, _, _) = fixture.session("ch/gh-down", RunStatus::Completed).await;
    TaskMerge::create_pr(
        fixture.runtime.db().pool(),
        task.id,
        "main",
        4,
        "https://github.com/o/r/pull/4",
    )
    .await
    .unwrap();
    let missing = fixture.temp.path().join("missing-state.json");
    let gh = GhCli::with_program(fake_gh(fixture.temp.path(), &missing));

    let open = fixture
        .runtime
        .merge_auto_archive()
        .poll_pull_requests(&fixture.runtime, &gh)
        .await
        .unwrap();

    assert_eq!(open, 1);
    assert_eq!(
        fixture.task(task.id).await.merge_state,
        Some(MergeStatus::Open)
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_an_agent_opened_is_tracked_once_after_its_run() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, run, tree) = fixture.session("ch/agent-pr", RunStatus::Completed).await;
    std::env::set_var("FAKE_BRANCH", "ch/agent-pr");
    std::fs::write(
        fixture.temp.path().join("pr-list.json"),
        r#"[{"number":21,"url":"https://github.com/o/r/pull/21","state":"OPEN","baseRefName":"main","mergeCommit":null}]"#,
    )
    .unwrap();
    let gh = GhCli::with_program(fake_gh(fixture.temp.path(), &fixture.temp.path().join("s")));
    let auto = fixture.runtime.merge_auto_archive();

    let created = auto
        .discover_pull_request(&fixture.runtime, run.id, &gh)
        .await
        .unwrap()
        .expect("the open pull request is tracked");
    assert_eq!(created.pr_number, Some(21));
    assert_eq!(created.target_branch_name.as_deref(), Some("main"));
    assert_eq!(created.pr_status, Some(MergeStatus::Open));
    assert_eq!(
        fixture.task(task.id).await.merge_state,
        Some(MergeStatus::Open)
    );
    assert_eq!(
        TaskMerge::open_pull_requests(fixture.runtime.db().pool())
            .await
            .unwrap()
            .len(),
        1
    );

    assert!(
        auto.discover_pull_request(&fixture.runtime, run.id, &gh)
            .await
            .unwrap()
            .is_none(),
        "a known pull request is not recorded twice"
    );
    assert!(tree.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_found_already_merged_archives_the_session() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, run, tree) = fixture
        .session("ch/agent-merged", RunStatus::Completed)
        .await;
    std::env::set_var("FAKE_BRANCH", "ch/agent-merged");
    std::fs::write(
        fixture.temp.path().join("pr-list.json"),
        r#"[{"number":22,"url":"https://github.com/o/r/pull/22","state":"MERGED","baseRefName":"main","mergeCommit":{"oid":"cafe"}}]"#,
    )
    .unwrap();
    let gh = GhCli::with_program(fake_gh(fixture.temp.path(), &fixture.temp.path().join("s")));

    let created = fixture
        .runtime
        .merge_auto_archive()
        .discover_pull_request(&fixture.runtime, run.id, &gh)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(created.pr_status, Some(MergeStatus::Merged));
    let archived = fixture.settled(task.id, |task| task.worktree_deleted).await;
    assert_eq!(archived.archive_reason, Some(ArchiveReason::Merged));
    assert!(!tree.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_without_a_pull_request_records_nothing() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new(true).await;
    let (task, run, _) = fixture.session("ch/no-pr", RunStatus::Completed).await;
    std::env::set_var("FAKE_BRANCH", "ch/no-pr");
    std::fs::write(fixture.temp.path().join("pr-list.json"), "[]").unwrap();
    let gh = GhCli::with_program(fake_gh(fixture.temp.path(), &fixture.temp.path().join("s")));

    let created = fixture
        .runtime
        .merge_auto_archive()
        .discover_pull_request(&fixture.runtime, run.id, &gh)
        .await
        .unwrap();

    assert!(created.is_none());
    assert_eq!(fixture.task(task.id).await.merge_state, None);
}
