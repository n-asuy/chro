//! Where sessions work and where delegated sessions branch from.
//!
//! Regression: a session running in the project checkout (no worktree) was
//! recorded with a generated `ch/…` branch that was never created. Delegating
//! from it then tried to cut the child's worktree from that branch and failed
//! with "branch '…' not found".

use std::path::{Path, PathBuf};

use db::models::{ProjectRecord, TaskRecord, TaskRun};
use local_runtime::LocalRuntime;
use local_runtime::{StartExecutionSessionParams, TaskService};

use super::support::{self, git};

struct Setup {
    _environment: support::Environment,
    _temp: tempfile::TempDir,
    runtime: LocalRuntime,
    repo: PathBuf,
}

/// A runtime over a one-commit repository on `main`, with the agent CLI
/// replaced by a script that exits at once.
async fn setup() -> Setup {
    let environment = support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    support::configure(&temp);
    let agent = temp.path().join("agent");
    std::fs::write(&agent, "#!/bin/sh\ncat >/dev/null\nexit 0\n").unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("CLAUDE_BIN", &agent);

    let repo = temp.path().join("repo");
    support::init_repo(&repo);
    std::fs::write(repo.join("README.md"), "hello").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    let runtime = support::bootstrap_runtime(&temp).await;
    Setup {
        _environment: environment,
        _temp: temp,
        runtime,
        repo,
    }
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    process::std_command("git")
        .current_dir(repo)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn a_session_in_the_project_checkout_records_no_branch_of_its_own() {
    let s = setup().await;
    let start = TaskService::new(&s.runtime)
        .start_execution_session(StartExecutionSessionParams {
            execution_location: None,
            prompt: Some("look around".into()),
            workspace_path: s.repo.clone(),
            resume_session_id: None,
            force_new_attempt: None,
            task_id: None,
            create_task_id: None,
            executor_profile_id: None,
            image_ids: None,
            use_worktree: Some(false),
            target_branch: None,
            selected_skill_ids: Vec::new(),
            context_refs: Vec::new(),
        })
        .await
        .unwrap();

    let pool = s.runtime.db().pool();
    let run = TaskRun::get(pool, start.task_run.id).await.unwrap();
    assert_eq!(
        run.workspace_path.as_deref(),
        Some(&*s.repo.to_string_lossy())
    );
    assert_eq!(
        run.branch_name, None,
        "the run works on the checkout's branch"
    );
    assert_eq!(run.target_branch, None);
    let task = TaskRecord::get(pool, run.task_id).await.unwrap();
    assert_eq!(task.branch, None);
}

#[tokio::test]
async fn delegating_from_the_project_checkout_branches_from_its_checked_out_branch() {
    let s = setup().await;
    let pool = s.runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(pool, &s.repo.to_string_lossy(), None)
        .await
        .unwrap()
        .project;
    // The state sessions recorded before the fix: working in the checkout,
    // under a branch name that does not exist.
    let parent = TaskRecord::new(project.id, "parent", None);
    parent.insert(pool).await.unwrap();
    TaskRecord::update_worktree_state(
        pool,
        parent.id,
        Some(s.repo.to_string_lossy().into_owned()),
        false,
        false,
    )
    .await
    .unwrap();
    TaskRecord::update_branch(pool, parent.id, Some("ch/0000-never-created".into()))
        .await
        .unwrap();

    let child = TaskService::new(&s.runtime)
        .delegate_task(parent.id, "Make the sidebar lighter".into(), None, None)
        .await
        .unwrap();

    let run = TaskRun::latest_for_task(pool, child.id)
        .await
        .unwrap()
        .expect("the child started a run");
    assert_eq!(run.target_branch.as_deref(), Some("main"));
    let branch = child.branch.expect("the child works on its own branch");
    assert!(branch_exists(&s.repo, &branch), "{branch} was created");
}

#[tokio::test]
async fn a_new_session_uses_the_caller_chosen_task_id_and_refuses_duplicates() {
    let s = setup().await;
    let chosen_id = uuid::Uuid::new_v4();
    let params = || StartExecutionSessionParams {
        execution_location: None,
        prompt: Some("match the optimistic row".into()),
        workspace_path: s.repo.clone(),
        resume_session_id: None,
        force_new_attempt: None,
        task_id: None,
        create_task_id: Some(chosen_id),
        executor_profile_id: None,
        image_ids: None,
        use_worktree: Some(false),
        target_branch: None,
        selected_skill_ids: Vec::new(),
        context_refs: Vec::new(),
    };
    let started = TaskService::new(&s.runtime)
        .start_execution_session(params())
        .await
        .unwrap();
    assert_eq!(started.task.id, chosen_id);

    let duplicate = TaskService::new(&s.runtime)
        .start_execution_session(params())
        .await
        .expect_err("reusing create_task_id must be rejected");
    assert!(matches!(
        duplicate,
        local_runtime::RuntimeError::BadRequest("task already exists")
    ));
}
