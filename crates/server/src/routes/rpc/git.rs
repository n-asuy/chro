//! Git operations endpoints.
//!
//! Two scopes share one set of path-based helpers:
//! - `/projects/:project_id/git/*` runs against the project's main checkout.
//! - `/task-runs/:id/git/*` runs against that run's worktree (session sandbox),
//!   so the Source Control panel reflects the active session's branch — the same
//!   worktree the file tree already roots at.

use axum::{
    extract::{Path, Query, State},
    routing::{get, post},
    Json, Router,
};
use db::models::{ProjectRecord, TaskRun};
use git::{build_changed_files_tree, build_git_decorations, DiffTarget, GitService};
pub(crate) use server_contract::{
    BranchListResponse, CommitRequest, CommitResponse, CurrentBranchResponse,
    DecoratedTreeResponse, DiffQuery, DiscardFilesRequest, GenerateCommitMessageRequest,
    GenerateCommitMessageResponse, GitStatusResponse, StageRequest, UnstageRequest,
    WorkingDiffEntry, WorkingDiffResponse,
};

use std::path::{Path as StdPath, PathBuf};

use crate::{
    identifiers::{resolve_project_id, resolve_task_run_id},
    ApiError, AppState,
};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        // Project (main checkout) scope.
        .route("/projects/:project_id/git/status", get(get_git_status))
        .route(
            "/projects/:project_id/git/decorated-tree",
            get(get_decorated_tree),
        )
        .route("/projects/:project_id/git/branches", get(list_branches))
        .route("/projects/:project_id/git/branch", get(get_current_branch))
        .route("/projects/:project_id/git/stage", post(stage_files))
        .route("/projects/:project_id/git/unstage", post(unstage_files))
        .route(
            "/projects/:project_id/git/commit-message",
            post(generate_commit_message),
        )
        .route("/projects/:project_id/git/commit", post(commit_changes))
        .route("/projects/:project_id/git/diff", get(get_diff))
        .route("/projects/:project_id/git/push", post(push_changes))
        .route("/projects/:project_id/git/pull", post(pull_changes))
        .route("/projects/:project_id/git/discard", post(discard_changes))
        .route(
            "/projects/:project_id/git/discard-files",
            post(discard_files),
        )
        .route("/projects/:project_id/git/init", post(init_repository))
        // Task-run (worktree) scope — mirrors the project routes, minus init.
        .route("/task-runs/:id/git/status", get(run_git_status))
        .route("/task-runs/:id/git/decorated-tree", get(run_decorated_tree))
        .route("/task-runs/:id/git/branches", get(run_list_branches))
        .route("/task-runs/:id/git/branch", get(run_current_branch))
        .route("/task-runs/:id/git/stage", post(run_stage_files))
        .route("/task-runs/:id/git/unstage", post(run_unstage_files))
        .route(
            "/task-runs/:id/git/commit-message",
            post(run_generate_commit_message),
        )
        .route("/task-runs/:id/git/commit", post(run_commit_changes))
        .route("/task-runs/:id/git/diff", get(run_get_diff))
        .route("/task-runs/:id/git/push", post(run_push_changes))
        .route("/task-runs/:id/git/pull", post(run_pull_changes))
        .route("/task-runs/:id/git/discard", post(run_discard_changes))
        .route("/task-runs/:id/git/discard-files", post(run_discard_files))
}

// --- Path resolution (the only per-scope difference) ---

async fn get_project_path(state: &AppState, identifier: &str) -> Result<PathBuf, ApiError> {
    let project_id = resolve_project_id(state.pool(), identifier).await?;
    let project = ProjectRecord::get(state.pool(), project_id).await?;
    Ok(PathBuf::from(&project.git_repo_path))
}

/// The worktree directory for a task run (its session sandbox). Prefers the
/// container ref, falling back to the recorded workspace path — the same
/// resolution the file-tree entry listing uses to root the run's tree.
async fn get_run_path(state: &AppState, identifier: &str) -> Result<PathBuf, ApiError> {
    Ok(get_run_worktree(state, identifier).await?.0)
}

/// `get_run_path` for an operation that changes the checkout: refused while
/// a cloud turn holds it.
async fn get_run_path_for_write(state: &AppState, identifier: &str) -> Result<PathBuf, ApiError> {
    let path = get_run_path(state, identifier).await?;
    if state.runtime().held_by_cloud_turn(&path) {
        return Err(ApiError::BadRequest(
            "This session's files are with its cloud turn. Change them when the turn ends.".into(),
        ));
    }
    Ok(path)
}

/// Like `get_run_path`, but also returns the run's branch name (needed to
/// resolve the merge-base for branch-compare diffs).
async fn get_run_worktree(
    state: &AppState,
    identifier: &str,
) -> Result<(PathBuf, Option<String>), ApiError> {
    let run_id = resolve_task_run_id(state.pool(), identifier).await?;
    let run = TaskRun::get(state.pool(), run_id).await?;
    let path = run
        .container_ref
        .or(run.workspace_path)
        .ok_or_else(|| ApiError::BadRequest("task run has no workspace path".into()))?;
    Ok((PathBuf::from(path), run.branch_name))
}

/// Run blocking git work on the blocking thread pool.
///
/// Every git2 / git-subprocess call is synchronous and can take a long time on
/// large repositories (revwalks, status scans, and especially `push`/`pull`
/// network round-trips). Running them inline on an async worker thread starves
/// the runtime: enough concurrent git requests block every worker and the whole
/// server stops making progress (requests hang, stream snapshots never get
/// produced, the UI appears frozen). Every handler routes its git work through
/// here so the async runtime stays responsive.
async fn blocking_git<F, T>(f: F) -> Result<T, ApiError>
where
    F: FnOnce(GitService) -> Result<T, ApiError> + Send + 'static,
    T: Send + 'static,
{
    local_runtime::perf::spawn_blocking_instrumented("git.rpc", move || f(GitService::new()))
        .await
        .map_err(|e| ApiError::Internal(format!("git task failed to join: {e}")))?
}

// --- Path-based helpers (shared by both scopes) ---

fn status_response(
    git_service: &GitService,
    path: &StdPath,
) -> Result<GitStatusResponse, ApiError> {
    let status = git_service.status(path)?;

    let current_branch = git_service.get_current_branch(path).ok();
    let (commits_ahead, commits_behind) = git_service.get_remote_status(path).unwrap_or((0, 0));

    Ok(GitStatusResponse {
        status: super::wire::response(status)?,
        current_branch,
        commits_ahead,
        commits_behind,
    })
}

/// Assemble the decorated tree from a working-tree status snapshot. The
/// changed-files tree is built from every changed path (staged, unstaged, and
/// untracked); decorations roll those statuses up to ancestor folders. Empty
/// (but not an error) when the path is not a repository.
fn decorated_tree_response(
    git_service: &GitService,
    path: &StdPath,
) -> Result<DecoratedTreeResponse, ApiError> {
    let status = git_service.status(path)?;

    let decorations = build_git_decorations(&status);

    let changed_paths: Vec<String> = status
        .staged
        .iter()
        .map(|change| change.path.clone())
        .chain(status.modified.iter().map(|change| change.path.clone()))
        .chain(status.untracked.iter().cloned())
        .collect();
    let changed_files_tree = build_changed_files_tree(&changed_paths);

    let current_branch = git_service.get_current_branch(path).ok();
    let (commits_ahead, commits_behind) = git_service.get_remote_status(path).unwrap_or((0, 0));

    Ok(DecoratedTreeResponse {
        status: super::wire::response(status)?,
        decorations: super::wire::response(decorations)?,
        changed_files_tree: super::wire::response(changed_files_tree)?,
        current_branch,
        commits_ahead,
        commits_behind,
    })
}

fn branches_response(
    git_service: &GitService,
    path: &StdPath,
) -> Result<BranchListResponse, ApiError> {
    if !git_service.is_repository(path) || git_service.is_head_unborn(path)? {
        return Ok(BranchListResponse {
            branches: Vec::new(),
            is_repository: false,
            default_branch: None,
        });
    }
    let branches = git_service.list_branches(path)?;
    Ok(BranchListResponse {
        branches: super::wire::response(branches)?,
        is_repository: true,
        default_branch: git_service.get_default_branch(path).ok().flatten(),
    })
}

fn current_branch_response(git_service: &GitService, path: &StdPath) -> CurrentBranchResponse {
    CurrentBranchResponse {
        branch: git_service.get_current_branch(path).ok(),
        pull_request: None,
    }
}

fn stage_response(
    git_service: &GitService,
    path: &StdPath,
    paths: &[String],
) -> Result<GitStatusResponse, ApiError> {
    git_service.stage(path, paths)?;
    status_response(git_service, path)
}

fn unstage_response(
    git_service: &GitService,
    path: &StdPath,
    paths: &[String],
) -> Result<GitStatusResponse, ApiError> {
    git_service.unstage(path, paths)?;
    status_response(git_service, path)
}

fn commit_response(
    git_service: &GitService,
    path: &StdPath,
    message: &str,
) -> Result<CommitResponse, ApiError> {
    if message.trim().is_empty() {
        return Err(ApiError::BadRequest("commit message is required".into()));
    }
    let commit_sha = git_service.commit_staged(path, message)?;
    Ok(CommitResponse { commit_sha })
}

/// Working-tree diff with full before/after content per file, including
/// untracked files. The diff base depends on `base`:
/// - `None` → against HEAD (uncommitted changes only).
/// - `Some(ref)` → against the merge-base of `branch` and `ref` (ALL changes the
///   branch introduced). Falls back to HEAD if the ref or branch can't resolve.
///
/// Empty when the path is not a repository or has no commit yet.
fn diff_response(
    git_service: &GitService,
    path: &StdPath,
    branch: Option<&str>,
    base: Option<&str>,
) -> Result<WorkingDiffResponse, ApiError> {
    if !git_service.is_repository(path) {
        return Ok(WorkingDiffResponse { diffs: Vec::new() });
    }

    let merge_base = match (base, branch) {
        (Some(base_ref), Some(branch_name)) => git_service
            .get_base_commit(path, branch_name, base_ref)
            .ok(),
        _ => None,
    };
    let base_commit = match merge_base.or_else(|| git_service.head_commit(path).ok()) {
        Some(commit) => commit,
        None => return Ok(WorkingDiffResponse { diffs: Vec::new() }),
    };

    let diffs = git_service.get_diffs(
        DiffTarget::Worktree {
            worktree_path: path,
            base_commit,
        },
        None,
    )?;
    let entries = diffs
        .into_iter()
        .filter_map(|diff| {
            let path = diff.path_key()?.to_string();
            Some(WorkingDiffEntry { path, diff })
        })
        .collect();
    Ok(WorkingDiffResponse { diffs: entries })
}

fn push_response(git_service: &GitService, path: &StdPath) -> Result<GitStatusResponse, ApiError> {
    git_service.push(path)?;
    status_response(git_service, path)
}

fn pull_response(git_service: &GitService, path: &StdPath) -> Result<GitStatusResponse, ApiError> {
    git_service.pull(path)?;
    status_response(git_service, path)
}

fn discard_response(
    git_service: &GitService,
    path: &StdPath,
) -> Result<GitStatusResponse, ApiError> {
    git_service.discard_all(path)?;
    status_response(git_service, path)
}

fn discard_files_response(
    git_service: &GitService,
    path: &StdPath,
    paths: &[String],
) -> Result<GitStatusResponse, ApiError> {
    git_service.discard_files(path, paths)?;
    status_response(git_service, path)
}

// --- Project-scoped handlers ---

async fn get_git_status(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| status_response(&git, &path)).await?,
    ))
}

async fn get_decorated_tree(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<DecoratedTreeResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| decorated_tree_response(&git, &path)).await?,
    ))
}

async fn list_branches(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<BranchListResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| branches_response(&git, &path)).await?,
    ))
}

async fn get_current_branch(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<server_contract::CurrentBranchQuery>,
) -> Result<Json<CurrentBranchResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    branch_response(path, query).await
}

async fn stage_files(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<StageRequest>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    let paths = payload.paths;
    Ok(Json(
        blocking_git(move |git| stage_response(&git, &path, &paths)).await?,
    ))
}

async fn unstage_files(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<UnstageRequest>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    let paths = payload.paths;
    Ok(Json(
        blocking_git(move |git| unstage_response(&git, &path, &paths)).await?,
    ))
}

async fn commit_changes(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<CommitRequest>,
) -> Result<Json<CommitResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    let message = payload.message;
    Ok(Json(
        blocking_git(move |git| commit_response(&git, &path, &message)).await?,
    ))
}

async fn get_diff(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<WorkingDiffResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    let base = query.base;
    Ok(Json(
        blocking_git(move |git| {
            let branch = git.get_current_branch(&path).ok();
            diff_response(&git, &path, branch.as_deref(), base.as_deref())
        })
        .await?,
    ))
}

async fn push_changes(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| push_response(&git, &path)).await?,
    ))
}

async fn pull_changes(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| pull_response(&git, &path)).await?,
    ))
}

async fn discard_changes(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| discard_response(&git, &path)).await?,
    ))
}

async fn discard_files(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(payload): Json<DiscardFilesRequest>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    let paths = payload.paths;
    Ok(Json(
        blocking_git(move |git| discard_files_response(&git, &path, &paths)).await?,
    ))
}

async fn init_repository(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<CurrentBranchResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    Ok(Json(
        blocking_git(move |git| {
            git.init_repository(&path)?;
            Ok(current_branch_response(&git, &path))
        })
        .await?,
    ))
}

// --- Task-run (worktree) scoped handlers ---

async fn run_git_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path(&state, &id).await?;
    Ok(Json(
        blocking_git(move |git| status_response(&git, &path)).await?,
    ))
}

async fn run_decorated_tree(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DecoratedTreeResponse>, ApiError> {
    let path = get_run_path(&state, &id).await?;
    Ok(Json(
        blocking_git(move |git| decorated_tree_response(&git, &path)).await?,
    ))
}

async fn run_list_branches(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<BranchListResponse>, ApiError> {
    let path = get_run_path(&state, &id).await?;
    Ok(Json(
        blocking_git(move |git| branches_response(&git, &path)).await?,
    ))
}

async fn run_current_branch(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<server_contract::CurrentBranchQuery>,
) -> Result<Json<CurrentBranchResponse>, ApiError> {
    let path = get_run_path(&state, &id).await?;
    branch_response(path, query).await
}

async fn run_stage_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<StageRequest>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path_for_write(&state, &id).await?;
    let paths = payload.paths;
    Ok(Json(
        blocking_git(move |git| stage_response(&git, &path, &paths)).await?,
    ))
}

async fn run_unstage_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<UnstageRequest>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path_for_write(&state, &id).await?;
    let paths = payload.paths;
    Ok(Json(
        blocking_git(move |git| unstage_response(&git, &path, &paths)).await?,
    ))
}

async fn run_commit_changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<CommitRequest>,
) -> Result<Json<CommitResponse>, ApiError> {
    let path = get_run_path_for_write(&state, &id).await?;
    let message = payload.message;
    Ok(Json(
        blocking_git(move |git| commit_response(&git, &path, &message)).await?,
    ))
}

async fn run_get_diff(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<WorkingDiffResponse>, ApiError> {
    let (path, branch) = get_run_worktree(&state, &id).await?;
    let base = query.base;
    Ok(Json(
        blocking_git(move |git| diff_response(&git, &path, branch.as_deref(), base.as_deref()))
            .await?,
    ))
}

async fn run_push_changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path(&state, &id).await?;
    Ok(Json(
        blocking_git(move |git| push_response(&git, &path)).await?,
    ))
}

async fn run_pull_changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path_for_write(&state, &id).await?;
    Ok(Json(
        blocking_git(move |git| pull_response(&git, &path)).await?,
    ))
}

async fn run_discard_changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path_for_write(&state, &id).await?;
    Ok(Json(
        blocking_git(move |git| discard_response(&git, &path)).await?,
    ))
}

async fn run_discard_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<DiscardFilesRequest>,
) -> Result<Json<GitStatusResponse>, ApiError> {
    let path = get_run_path_for_write(&state, &id).await?;
    let paths = payload.paths;
    Ok(Json(
        blocking_git(move |git| discard_files_response(&git, &path, &paths)).await?,
    ))
}

fn commit_message_context(
    git: &GitService,
    path: &StdPath,
) -> Result<git::CommitMessageContext, ApiError> {
    Ok(git.commit_message_context(path)?)
}

async fn generate_commit_message(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(_payload): Json<GenerateCommitMessageRequest>,
) -> Result<Json<GenerateCommitMessageResponse>, ApiError> {
    let path = get_project_path(&state, &project_id).await?;
    let context = blocking_git(move |git| commit_message_context(&git, &path)).await?;
    let message = state
        .runtime()
        .generate_commit_message(None, context)
        .await?;
    Ok(Json(GenerateCommitMessageResponse { message }))
}

async fn run_generate_commit_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(_payload): Json<GenerateCommitMessageRequest>,
) -> Result<Json<GenerateCommitMessageResponse>, ApiError> {
    let path = get_run_path(&state, &id).await?;
    let run_id = resolve_task_run_id(state.pool(), &id).await?;
    let run = TaskRun::get(state.pool(), run_id).await?;
    let context = blocking_git(move |git| commit_message_context(&git, &path)).await?;
    let message = state
        .runtime()
        .generate_commit_message(run.executor, context)
        .await?;
    Ok(Json(GenerateCommitMessageResponse { message }))
}

async fn branch_response(
    path: PathBuf,
    query: server_contract::CurrentBranchQuery,
) -> Result<Json<CurrentBranchResponse>, ApiError> {
    let checkout = path.clone();
    let mut response =
        blocking_git(move |git| Ok(current_branch_response(&git, &checkout))).await?;
    if query.include_pull_request && response.branch.is_some() {
        response.pull_request = github::read(path).await;
    }
    Ok(Json(response))
}

mod github {
    use super::*;
    use serde_json::Value;
    use server_contract::{
        CheckDiagnostic, GitPullRequest, PullRequestCheck, PullRequestComment, PullRequestThread,
    };
    use std::{process::Stdio, time::Duration};
    use tokio::{io::AsyncReadExt, time::timeout};

    // Let gh resolve the checked-out branch and the base repository, including
    // fork PRs. Use the node ID for both queries so a checkout change between
    // calls can't mix checks and threads from two PRs.
    const CHECKS: &str = r#"query($id: ID!, $endCursor: String) {
      node(id: $id) { ... on PullRequest {
        commits(last: 1) { nodes { commit { statusCheckRollup {
          contexts(first: 50, after: $endCursor) {
            pageInfo { hasNextPage endCursor }
            nodes {
              ... on CheckRun { id name status conclusion detailsUrl title summary text
                annotations(first: 30) { nodes { annotationLevel path location { start { line } } message } }
              }
              ... on StatusContext { id context state targetUrl description }
            }
          }
        } } } }
      } }
    }"#;
    const THREADS: &str = r#"query($id: ID!, $endCursor: String) {
      node(id: $id) { ... on PullRequest {
        reviewThreads(first: 50, after: $endCursor) {
          pageInfo { hasNextPage endCursor }
          nodes { id isResolved isOutdated path line diffSide
            comments(first: 30) { nodes { author { login } body url } }
          }
        }
      } }
    }"#;

    // Bound both latency and memory. Dropping the future on timeout kills gh.
    async fn gh(path: &StdPath, args: &[&str]) -> Option<Vec<u8>> {
        let mut child = process::tokio_command("gh")
            .args(args)
            .current_dir(path)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_PAGER", "cat")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut bytes = Vec::new();
        const LIMIT: u64 = 8 * 1024 * 1024;
        child
            .stdout
            .take()?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        (bytes.len() as u64 <= LIMIT && child.wait().await.ok()?.success()).then_some(bytes)
    }

    async fn pages(path: &StdPath, id: &str, query: &str) -> Option<Vec<Value>> {
        let raw = gh(
            path,
            &[
                "api",
                "graphql",
                "--paginate",
                "-f",
                &format!("id={id}"),
                "-f",
                &format!("query={query}"),
            ],
        )
        .await?;
        serde_json::Deserializer::from_slice(&raw)
            .into_iter()
            .collect::<Result<_, _>>()
            .ok()
    }

    fn excerpt(s: &str) -> String {
        let mut chars = s.trim().chars();
        let mut result: String = chars.by_ref().take(4000).collect();
        if chars.next().is_some() {
            result.push('…');
        }
        result
    }

    fn check(node: &Value) -> Option<PullRequestCheck> {
        let text = |field: &str| node[field].as_str().filter(|s| !s.trim().is_empty());
        let annotations = node["annotations"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["annotationLevel"] != "NOTICE")
            .filter_map(|a| {
                Some(CheckDiagnostic {
                    path: a["path"].as_str()?.into(),
                    line: a["location"]["start"]["line"].as_u64()? as usize,
                    message: excerpt(a["message"].as_str()?),
                })
            })
            .collect();
        Some(PullRequestCheck {
            id: text("id")?.into(),
            name: text("name").or_else(|| text("context"))?.into(),
            status: text("conclusion")
                .or_else(|| text("state"))
                .or_else(|| text("status"))?
                .into(),
            url: text("detailsUrl")
                .or_else(|| text("targetUrl"))
                .map(String::from),
            summary: excerpt(
                &["title", "summary", "text", "description"]
                    .into_iter()
                    .filter_map(text)
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            annotations,
        })
    }

    fn thread(node: &Value) -> Option<PullRequestThread> {
        let comments: Vec<_> = node["comments"]["nodes"]
            .as_array()?
            .iter()
            .filter_map(|c| {
                Some(PullRequestComment {
                    author: c["author"]["login"].as_str().unwrap_or("ghost").into(),
                    body: excerpt(c["body"].as_str()?),
                    url: c["url"].as_str()?.into(),
                })
            })
            .collect();
        if comments.is_empty() {
            return None;
        }
        Some(PullRequestThread {
            id: node["id"].as_str()?.into(),
            resolved: node["isResolved"].as_bool()?,
            outdated: node["isOutdated"].as_bool()?,
            path: node["path"].as_str()?.into(),
            line: node["line"].as_u64().map(|n| n as usize),
            side: node["diffSide"].as_str()?.into(),
            comments,
        })
    }

    fn parse(header: Value, checks: &[Value], threads: &[Value]) -> Option<GitPullRequest> {
        let mut pr: GitPullRequest = serde_json::from_value(header).ok()?;
        for page in checks {
            let nodes = &page["data"]["node"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
                ["contexts"]["nodes"];
            pr.checks
                .extend(nodes.as_array().into_iter().flatten().filter_map(check));
        }
        for page in threads {
            let nodes = &page["data"]["node"]["reviewThreads"]["nodes"];
            pr.threads
                .extend(nodes.as_array().into_iter().flatten().filter_map(thread));
        }
        Some(pr)
    }

    async fn fetch(path: &StdPath) -> Option<GitPullRequest> {
        let header: Value = serde_json::from_slice(
            &gh(path, &["pr", "view", "--json", "id,number,title,url,state"]).await?,
        )
        .ok()?;
        let id = header["id"].as_str()?;
        let (checks, threads) = tokio::join!(pages(path, id, CHECKS), pages(path, id, THREADS));
        let mut pr = parse(header, &checks?, &threads?)?;
        // Actions often supplies neither a summary nor a useful diagnostic.
        // Only ask for the failed steps of the specific job, never a whole run.
        let missing = pr
            .checks
            .iter_mut()
            .filter(|c| c.status == "FAILURE" && c.summary.is_empty() && c.annotations.is_empty())
            .take(5);
        let logs = futures::future::join_all(missing.map(|c| async move {
            let job = c
                .url
                .as_deref()?
                .split_once("/job/")?
                .1
                .split(['?', '#'])
                .next()?;
            let job = job.parse::<u64>().ok()?.to_string();
            let raw = gh(path, &["run", "view", "--job", &job, "--log-failed"]).await?;
            let tail = &raw[raw.len().saturating_sub(4000)..];
            c.summary = String::from_utf8_lossy(tail).trim().to_owned();
            Some(())
        }));
        let _ = timeout(Duration::from_secs(4), logs).await;
        Some(pr)
    }

    pub(super) async fn read(path: PathBuf) -> Option<GitPullRequest> {
        timeout(Duration::from_secs(20), fetch(&path))
            .await
            .ok()
            .flatten()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;

        #[test]
        fn reads_annotations_legacy_statuses_replies_and_resolved_threads() {
            let header = json!({"number":421,"title":"Fix","url":"https://github.com/a/b/pull/421","state":"OPEN"});
            let nodes = json!([
                {"id":"c","name":"lint","status":"COMPLETED","conclusion":"FAILURE","annotations":{"nodes":[{"annotationLevel":"FAILURE","location":{"start":{"line":42}},"path":"a.rs","message":"broken"}]}},
                {"id":"s","context":"test","state":"PENDING"},
                {"id":"b","name":"build","status":"COMPLETED","conclusion":"SUCCESS"}
            ]);
            let checks = json!({"data":{"node":{"commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"nodes":nodes}}}}]}}}});
            let page = |resolved| json!({"data":{"node":{"reviewThreads":{"nodes":[{"id":"x","isResolved":resolved,"isOutdated":false,"path":"b","line":4,"diffSide":"LEFT","comments":{"nodes":[{"author":{"login":"amy"},"body":"fix","url":"u"},{"author":null,"body":"reply","url":"r"}]}}]}}}});
            let pr = parse(header, &[checks], &[page(false), page(true)]).unwrap();
            assert_eq!(pr.checks[0].status, "FAILURE");
            assert_eq!(pr.checks[0].annotations[0].line, 42);
            assert_eq!(pr.checks[1].status, "PENDING");
            assert_eq!(pr.checks[2].status, "SUCCESS");
            assert_eq!(pr.threads[0].comments[1].author, "ghost");
            assert!(!pr.threads[0].resolved);
            assert!(pr.threads[1].resolved);
            assert_eq!(pr.threads[0].side, "LEFT");
            assert!(parse(Value::Null, &[], &[]).is_none());
        }

        #[tokio::test]
        async fn inaccessible_checkout_is_quiet() {
            assert_eq!(
                read(PathBuf::from("/missing/chro-test-checkout")).await,
                None
            );
        }
    }
}

#[cfg(test)]
mod unborn_tests {
    use super::*;
    use crate::test_support;

    #[tokio::test]
    async fn unborn_head_is_not_a_usable_repository_for_the_composer_tray() {
        let app = test_support::app().await;
        let path = app.dir.path().join("unborn");
        std::fs::create_dir(&path).unwrap();
        test_support::git(&path, &["init", "-q", "-b", "main"]);
        std::fs::write(path.join("untracked.txt"), "keep me\n").unwrap();
        let git = GitService::new();
        let response = branches_response(&git, &path).unwrap();
        assert!(!response.is_repository);
        assert!(response.branches.is_empty());
        assert!(response.default_branch.is_none());

        git.init_repository(&path).unwrap();
        let response = branches_response(&git, &path).unwrap();
        assert!(response.is_repository);
        assert!(response.branches.iter().any(|branch| branch.name == "main"));
    }

    #[tokio::test]
    async fn creating_session_on_unborn_base_returns_actionable_error() {
        let app = test_support::app().await;
        let path = app.dir.path().join("unborn-session");
        std::fs::create_dir(&path).unwrap();
        test_support::git(&path, &["init", "-q", "-b", "main"]);
        let error = local_runtime::TaskService::new(app.state.runtime())
            .start_execution_session(local_runtime::StartExecutionSessionParams {
                prompt: Some("hi".into()),
                workspace_path: path,
                use_worktree: Some(true),
                target_branch: Some("main".into()),
                execution_location: None,
                resume_session_id: None,
                force_new_attempt: None,
                task_id: None,
                create_task_id: None,
                executor_profile_id: None,
                image_ids: None,
                selected_skill_ids: Vec::new(),
                context_refs: Vec::new(),
            })
            .await
            .expect_err("an unborn base cannot start a worktree session");
        assert!(matches!(
            &error,
            local_runtime::RuntimeError::Git(git::GitServiceError::UnbornHead)
        ));
        let message = error.to_string();
        assert!(message.contains("first commit"), "{message}");
        assert!(message.contains("switch off Worktree"), "{message}");
        use axum::response::IntoResponse;
        assert_eq!(
            ApiError::Runtime(error).into_response().status(),
            axum::http::StatusCode::BAD_REQUEST
        );
        let tasks = db::models::TaskRecord::list_all(app.pool()).await.unwrap();
        assert!(tasks.is_empty(), "reject before persisting a task");
    }
}

#[cfg(test)]
mod commit_message_tests {
    use super::*;
    use axum::response::IntoResponse;
    #[tokio::test]
    async fn both_routes_reject_an_empty_index_over_http() {
        use tower::ServiceExt;
        let app = crate::test_support::app().await;
        let project = app.project("commit-message-http").await;
        let task = app.task(&project, "Empty index").await;
        let mut run = TaskRun::new_local(task.id, None);
        run.workspace_path = Some(project.git_repo_path.clone());
        run.insert(app.pool()).await.unwrap();
        for path in [
            format!("/projects/{}/git/commit-message", project.id),
            format!("/task-runs/{}/git/commit-message", run.id),
        ] {
            let response = router()
                .with_state(app.state.clone())
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri(path)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from("{}"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert!(String::from_utf8_lossy(&body).contains("no staged changes"));
        }
    }

    #[tokio::test]
    async fn empty_index_is_bad_request_before_agent_generation() {
        let app = crate::test_support::app().await;
        let path = app.dir.path().join("commit-message-empty");
        std::fs::create_dir(&path).unwrap();
        crate::test_support::git(&path, &["init", "-q"]);
        let error = blocking_git(move |git| commit_message_context(&git, &path))
            .await
            .unwrap_err();
        assert_eq!(
            error.into_response().status(),
            axum::http::StatusCode::BAD_REQUEST
        );
    }
}
