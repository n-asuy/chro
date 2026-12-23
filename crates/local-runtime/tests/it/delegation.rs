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

#[tokio::test]
async fn shared_delegation_borrows_the_live_checkout_without_a_merge_target_or_fallback() {
    use server_contract::{operator::api::DelegateWorkspace, BaseCodingAgent, ExecutorProfileId};

    let s = setup().await;
    let pool = s.runtime.db().pool();
    let service = TaskService::new(&s.runtime);
    let project = ProjectRecord::ensure_with_name_hint(pool, &s.repo.to_string_lossy(), None)
        .await
        .unwrap()
        .project;
    let path = s.repo.with_file_name("parent");
    git(
        &s.repo,
        &["worktree", "add", "-b", "feature", path.to_str().unwrap()],
    );
    let mut parent = TaskRecord::new(project.id, "parent", None);
    parent.worktree_path = Some(path.to_string_lossy().into_owned());
    parent.branch = Some("feature".into());
    parent.insert(pool).await.unwrap();
    std::fs::write(path.join("README.md"), "uncommitted").unwrap();
    std::fs::write(path.join("private.txt"), "untracked").unwrap();
    let before = git(&s.repo, &["worktree", "list", "--porcelain"]);
    let claude = ExecutorProfileId::new(BaseCodingAgent::ClaudeCode);
    let child = service
        .delegate_with_workspace(
            parent.id,
            "edit".into(),
            Some(claude),
            None,
            Some(DelegateWorkspace::SameEdit),
        )
        .await
        .unwrap();
    assert_eq!(child.delegated_from_id, Some(parent.id));
    assert_eq!(child.worktree_path, parent.worktree_path);
    assert_eq!(child.branch, parent.branch);
    assert_eq!(
        service.delegated_workspace(child.id).await.unwrap(),
        Some(DelegateWorkspace::SameEdit)
    );
    let run = TaskRun::latest_for_task(pool, child.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.workspace_path, parent.worktree_path);
    assert_eq!(run.branch_name, parent.branch);
    assert!(run.target_branch.is_none());
    assert!(service.merge_task_run(run.id, None).await.is_err());
    assert!(service.abort_conflicts(run.id).await.is_err());
    assert!(service
        .rebase_task_run(run.id, "main".into(), None)
        .await
        .is_err());
    assert!(service
        .delete_plan(child.id)
        .await
        .unwrap()
        .worktrees
        .is_empty());
    assert_eq!(git(&s.repo, &["worktree", "list", "--porcelain"]), before);
    assert_eq!(
        std::fs::read_to_string(path.join("README.md")).unwrap(),
        "uncommitted"
    );
    assert!(path.join("private.txt").exists());
    s.runtime.stop_run(run.id).await.unwrap().await;
    git(&path, &["switch", "-c", "other"]);
    assert!(service.ensure_run_workspace(&run, &project).await.is_err());
}

#[tokio::test]
async fn shared_delegation_rejects_invalid_requests_before_creating_children() {
    use server_contract::{
        operator::api::DelegateWorkspace, BaseCodingAgent, ExecutionLocation, ExecutorProfileId,
    };

    let s = setup().await;
    let pool = s.runtime.db().pool();
    let service = TaskService::new(&s.runtime);
    let project = ProjectRecord::ensure_with_name_hint(pool, &s.repo.to_string_lossy(), None)
        .await
        .unwrap()
        .project;
    let parent = TaskRecord::new(project.id, "parent", None);
    parent.insert(pool).await.unwrap();
    let request = |mode, location| {
        service.delegate_with_workspace(
            parent.id,
            "inspect".into(),
            Some(ExecutorProfileId::new(BaseCodingAgent::ClaudeCode)),
            location,
            Some(mode),
        )
    };
    assert!(request(DelegateWorkspace::SameEdit, None).await.is_err());
    TaskRecord::update_worktree_state(
        pool,
        parent.id,
        Some(s.repo.to_string_lossy().into_owned()),
        false,
        false,
    )
    .await
    .unwrap();
    assert!(request(DelegateWorkspace::Same, None).await.is_err());
    assert!(
        request(DelegateWorkspace::SameEdit, Some(ExecutionLocation::Cloud))
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM task_records WHERE project_id = ?")
        .bind(project.id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

/// Exercise the real launcher up to thread/start, without an account or a
/// network call. Only write the fixture's sentinel outside the checkout.
#[tokio::test]
async fn shared_review_starts_codex_read_only_in_the_dirty_parent_directory() {
    use server_contract::operator::api::DelegateWorkspace;
    use std::time::Duration;

    let s = setup().await;
    let fake = s._temp.path().join("codex");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
[ "$1" = app-server ] || exit 0
while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*) result='{"userAgent":"test","codexHome":"/tmp","platformFamily":"unix","platformOs":"macos"}' ;;
        *'"method":"getAuthStatus"'*) result='{"authMethod":"chatgpt"}' ;;
        *'"method":"thread/start"'*)
            case "$line" in *'"sandbox":"read-only"'*) ;; *) exit 1 ;; esac
            case "$line" in *'"approvalPolicy":"never"'*) ;; *) exit 1 ;; esac
            [ "$(cat README.md)" = dirty ] && printf ok > "$(dirname "$0")/review-started"
            exit 0 ;;
        *) continue ;;
    esac
    printf '{"id":%s,"result":%s}\n' "$id" "$result"
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::env::set_var("CODEX_BIN", &fake);
    let pool = s.runtime.db().pool();
    let project = ProjectRecord::ensure_with_name_hint(pool, &s.repo.to_string_lossy(), None)
        .await
        .unwrap()
        .project;
    let mut parent = TaskRecord::new(project.id, "parent", None);
    parent.worktree_path = Some(s.repo.to_string_lossy().into_owned());
    parent.insert(pool).await.unwrap();
    std::fs::write(s.repo.join("README.md"), "dirty").unwrap();
    let child = TaskService::new(&s.runtime)
        .delegate_with_workspace(
            parent.id,
            "review".into(),
            None,
            None,
            Some(DelegateWorkspace::Same),
        )
        .await
        .unwrap();
    let run = TaskRun::latest_for_task(pool, child.id)
        .await
        .unwrap()
        .unwrap();
    let marker = s._temp.path().join("review-started");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Codex receives a restricted thread/start in the live checkout");
    s.runtime.stop_run(run.id).await.unwrap().await;
    assert_eq!(child.worktree_path, parent.worktree_path);
    assert!(run.branch_name.is_none());
    assert_eq!(git(&s.repo, &["status", "--porcelain"]), "M README.md");
}
