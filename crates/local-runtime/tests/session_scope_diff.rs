//! A session's own changes against everything its branch would merge.
//!
//! A branch can carry commits from before the session started (another
//! session worked on it first). The session scope measures from the commit the
//! session's first run started on, so those commits stay out of it; the branch
//! scope keeps the merge-base view.
//!
//! The diff stream is `stream_diff_scoped` with a `log_types::DiffScope`; no
//! runtime-file option is involved. The later-run fixture also pins
//! earliest-run selection, including a null first baseline; both fallback
//! cases compare the complete snapshots.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use db::models::{ProjectRecord, TaskRecord, TaskRun};
use futures::StreamExt;
use local_runtime::LocalRuntime;
use log_types::DiffScope;
use log_types::LogEntry;
use runtime::{Runtime, RuntimeOptions};
use uuid::Uuid;

const BRANCH: &str = "ch/scoped";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = process::std_command("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("failed to spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn commit_file(dir: &Path, name: &str, contents: &str, message: &str) {
    std::fs::write(dir.join(name), contents).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", message]);
}

struct Fixture {
    _temp: tempfile::TempDir,
    runtime: LocalRuntime,
    repo: PathBuf,
    worktree: PathBuf,
    run: Uuid,
}

/// `main` with one file; the session branch with `earlier.md` committed before
/// the session started, and `mine.md` written by the session (uncommitted).
/// `recorded` says whether the session's run recorded its start commit.
async fn branch_with_earlier_work(recorded: bool) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);

    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--initial-branch=main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    commit_file(&repo, "shared.md", "base\n", "init");

    let worktree = temp.path().join("worktrees").join("scoped");
    git(
        &repo,
        &["worktree", "add", "-b", BRANCH, worktree.to_str().unwrap()],
    );
    commit_file(&worktree, "earlier.md", "before\n", "earlier session");
    let session_start = git(&worktree, &["rev-parse", "HEAD"]);
    std::fs::write(worktree.join("mine.md"), "this session\n").unwrap();

    let runtime = LocalRuntime::bootstrap(RuntimeOptions {
        user_id: "test-user".into(),
        db_path: Some(temp.path().join("test.db")),
    })
    .await
    .unwrap();
    let pool = runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(pool, repo.to_string_lossy().as_ref(), None)
        .await
        .unwrap();
    let mut task = TaskRecord::new(project.id, "scoped", None);
    task.branch = Some(BRANCH.into());
    task.worktree_path = Some(worktree.to_string_lossy().into_owned());
    task.insert(pool).await.unwrap();

    let mut run = TaskRun::new_local(task.id, None);
    run.branch_name = Some(BRANCH.into());
    run.target_branch = Some("main".into());
    run.workspace_path = Some(worktree.to_string_lossy().into_owned());
    run.container_ref = run.workspace_path.clone();
    run.before_head_commit = recorded.then_some(session_start.clone());
    run.created_at = chrono::Utc::now() - chrono::Duration::minutes(2);
    run.insert(pool).await.unwrap();

    // Request the later run's stream. Its different, valid baseline must never
    // replace the first run's value, including when that first value is null.
    let mut later = TaskRun::new_local(task.id, None);
    later.branch_name = run.branch_name.clone();
    later.target_branch = run.target_branch.clone();
    later.workspace_path = run.workspace_path.clone();
    later.container_ref = run.container_ref.clone();
    later.before_head_commit = Some(if recorded {
        git(&repo, &["rev-parse", "main"])
    } else {
        session_start
    });
    later.created_at = chrono::Utc::now() - chrono::Duration::minutes(1);
    later.insert(pool).await.unwrap();

    Fixture {
        _temp: temp,
        runtime,
        repo,
        worktree,
        run: later.id,
    }
}

/// The paths in a diff stream's initial snapshot.
async fn changed_paths(fixture: &Fixture, scope: DiffScope) -> BTreeSet<String> {
    let mut stream = fixture
        .runtime
        .stream_diff_scoped(fixture.run, true, scope)
        .await
        .expect("the diff stream starts");
    let mut paths = BTreeSet::new();
    while let Some(entry) = stream.next().await {
        let entry = entry.expect("a diff entry");
        if diff_stream::is_snapshot_complete(&entry) {
            return paths;
        }
        let LogEntry::JsonPatch(ops) = entry else {
            continue;
        };
        for op in ops.as_array().into_iter().flatten() {
            if let Some(path) = op["path"]
                .as_str()
                .and_then(|path| path.strip_prefix("/diffs/"))
            {
                paths.insert(path.replace("~1", "/").replace("~0", "~"));
            }
        }
    }
    panic!("the stream ended before its snapshot was complete");
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|path| path.to_string()).collect()
}

#[tokio::test]
async fn the_session_scope_leaves_out_work_from_before_the_session() {
    let _env = super::support::environment().await;
    let fixture = branch_with_earlier_work(true).await;

    assert_eq!(
        changed_paths(&fixture, DiffScope::Session).await,
        set(&["mine.md"])
    );
    assert_eq!(
        changed_paths(&fixture, DiffScope::Branch).await,
        set(&["earlier.md", "mine.md"])
    );
}

#[tokio::test]
async fn a_start_rewritten_by_a_rebase_falls_back_to_the_branch() {
    let _env = super::support::environment().await;
    let fixture = branch_with_earlier_work(true).await;
    // `main` moves on and the branch is replayed onto it: the session's
    // recorded start is no longer in the branch's history.
    commit_file(
        &fixture.repo,
        "landed.md",
        "elsewhere\n",
        "other session landed",
    );
    git(&fixture.worktree, &["stash", "--include-untracked"]);
    git(&fixture.worktree, &["rebase", "main"]);
    git(&fixture.worktree, &["stash", "pop"]);

    let session = changed_paths(&fixture, DiffScope::Session).await;
    let branch = changed_paths(&fixture, DiffScope::Branch).await;
    assert_eq!(session, set(&["earlier.md", "mine.md"]));
    assert_eq!(session, branch);
}

#[tokio::test]
async fn an_unrecorded_start_falls_back_to_the_branch() {
    let _env = super::support::environment().await;
    let fixture = branch_with_earlier_work(false).await;

    let session = changed_paths(&fixture, DiffScope::Session).await;
    let branch = changed_paths(&fixture, DiffScope::Branch).await;
    assert_eq!(session, set(&["earlier.md", "mine.md"]));
    assert_eq!(session, branch);
}
