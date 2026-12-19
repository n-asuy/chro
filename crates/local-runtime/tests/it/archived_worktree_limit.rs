//! Over the archive limit, archived sessions lose their worktrees oldest
//! archive first; branches stay, and a restored session rebuilds its worktree
//! from the branch when it is sent to again.

use std::path::{Path, PathBuf};

use db::models::{ProjectRecord, TaskRecord, TaskRun};
use db::types::{RunStatus, TaskStatus};
use local_runtime::TaskService;
use local_runtime::{KeepReason, LocalRuntime};
use uuid::Uuid;

fn git(dir: &Path, args: &[&str]) -> bool {
    super::support::git(dir, args);
    true
}

struct Fixture {
    temp: tempfile::TempDir,
    runtime: LocalRuntime,
    repo: PathBuf,
    project: ProjectRecord,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        super::support::configure(&temp);
        let repo = temp.path().join("repo");
        super::support::init_repo(&repo);
        std::fs::write(repo.join("README.md"), "hello").unwrap();
        assert!(git(&repo, &["add", "."]));
        assert!(git(&repo, &["commit", "-m", "init"]));
        let runtime = super::support::bootstrap_runtime(&temp).await;
        let project = ProjectRecord::ensure_with_name_hint(
            runtime.db().pool(),
            repo.to_string_lossy().as_ref(),
            None,
        )
        .await
        .unwrap()
        .project;
        Self {
            temp,
            runtime,
            repo,
            project,
        }
    }

    /// A session with a finished run in its own worktree on `branch`.
    async fn session(&self, branch: &str) -> (TaskRecord, TaskRun, PathBuf) {
        let worktree = self.temp.path().join("worktrees").join(branch);
        assert!(git(
            &self.repo,
            &["worktree", "add", "-b", branch, worktree.to_str().unwrap()]
        ));
        std::fs::write(worktree.join("build.log"), vec![b'x'; 64 * 1024]).unwrap();
        assert!(git(&worktree, &["add", "."]));
        assert!(git(&worktree, &["commit", "-m", "work"]));

        let pool = self.runtime.db().pool();
        let path = worktree.to_string_lossy().into_owned();
        let mut task = TaskRecord::new(self.project.id, branch, None);
        task.branch = Some(branch.into());
        task.worktree_path = Some(path.clone());
        task.insert(pool).await.unwrap();
        let mut run = TaskRun::new_local(task.id, None);
        run.branch_name = Some(branch.into());
        run.container_ref = Some(path.clone());
        run.workspace_path = Some(path);
        run.status = RunStatus::Completed;
        run.insert(pool).await.unwrap();
        (task, run, worktree)
    }

    async fn archive(&self, task_id: Uuid, days_ago: i64) {
        TaskService::new(&self.runtime)
            .update_task_status(task_id, TaskStatus::Cancelled)
            .await
            .unwrap();
        sqlx::query("UPDATE task_records SET archived_at = datetime('now', ?) WHERE id = ?")
            .bind(format!("-{days_ago} days"))
            .bind(task_id)
            .execute(self.runtime.db().pool())
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn over_the_limit_clean_archived_worktrees_go_and_the_rest_stay() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new().await;
    let (oldest, oldest_run, oldest_tree) = fixture.session("ch/oldest").await;
    let (dirty, _, dirty_tree) = fixture.session("ch/dirty").await;
    let (open, _, open_tree) = fixture.session("ch/open").await;
    std::fs::write(dirty_tree.join("notes.md"), "not committed").unwrap();
    fixture.archive(oldest.id, 9).await;
    fixture.archive(dirty.id, 5).await;
    assert_eq!(open.status, TaskStatus::Pending);

    let report = fixture
        .runtime
        .archived_worktree_limit()
        .run(&fixture.runtime, Some(1))
        .await
        .unwrap();

    let removed: Vec<&str> = report.removed.iter().map(|w| w.path.as_str()).collect();
    assert_eq!(removed, vec![oldest_tree.to_str().unwrap()]);
    assert!(!oldest_tree.exists());
    assert!(
        git(&fixture.repo, &["rev-parse", "--verify", "ch/oldest"]),
        "the branch outlives the worktree"
    );
    assert_eq!(report.kept.len(), 1);
    assert_eq!(report.kept[0].worktree.path, dirty_tree.to_string_lossy());
    assert_eq!(
        report.kept[0].reason,
        KeepReason::UncommittedChanges { files: 1 }
    );
    assert!(dirty_tree.join("notes.md").exists());
    assert!(
        open_tree.exists(),
        "a session that is not archived keeps its worktree"
    );
    assert_eq!(report.worktree_count, 1);
    assert!(report.total_bytes > 0);

    let pool = fixture.runtime.db().pool();
    let task = TaskRecord::get(pool, oldest.id).await.unwrap();
    assert!(
        task.worktree_deleted,
        "the session knows its worktree is gone"
    );
    assert_eq!(task.worktree_path, None);
    assert!(
        TaskRun::get(pool, oldest_run.id)
            .await
            .unwrap()
            .worktree_deleted
    );

    // Restore and send: the worktree comes back from the branch.
    let service = TaskService::new(&fixture.runtime);
    service
        .update_task_status(oldest.id, TaskStatus::Completed)
        .await
        .unwrap();
    let run = TaskRun::get(pool, oldest_run.id).await.unwrap();
    let rebuilt = service
        .ensure_run_workspace(&run, &fixture.project)
        .await
        .unwrap();
    assert!(rebuilt.join("build.log").exists(), "committed work is back");
    assert!(git(&rebuilt, &["rev-parse", "--verify", "HEAD"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn under_the_limit_every_archived_worktree_stays() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new().await;
    let (task, _, tree) = fixture.session("ch/kept").await;
    fixture.archive(task.id, 30).await;

    let report = fixture
        .runtime
        .archived_worktree_limit()
        .run(&fixture.runtime, Some(1024 * 1024 * 1024))
        .await
        .unwrap();

    assert!(report.removed.is_empty());
    assert!(report.kept.is_empty());
    assert_eq!(report.worktree_count, 1);
    assert!(tree.exists());
    assert!(
        fixture
            .runtime
            .archived_worktree_limit()
            .report()
            .await
            .is_some(),
        "the latest report is kept for the settings page"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_a_process_works_in_stays() {
    let _env = super::support::environment().await;
    let fixture = Fixture::new().await;
    let (task, _, tree) = fixture.session("ch/busy").await;
    fixture.archive(task.id, 30).await;
    use std::io::{Read, Write};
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
    assert_eq!(&ready, b"ready\n");

    let report = fixture
        .runtime
        .archived_worktree_limit()
        .run(&fixture.runtime, Some(1))
        .await
        .unwrap();
    let _ = process.kill();
    let _ = process.wait();

    assert!(report.removed.is_empty());
    assert!(tree.exists());
    let KeepReason::ProcessesRunning { processes } = &report.kept[0].reason else {
        panic!("expected processes, got {:?}", report.kept[0].reason);
    };
    assert!(
        processes.iter().any(|p| p.starts_with("cat")),
        "{processes:?}"
    );
}
