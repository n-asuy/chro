use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use backend_client::{DiffQuery, GitScope, SIDECAR_READ_TIMEOUT};
use server_contract::{MergeTaskRunRequest, RebaseTaskRunRequest};

type CapturedCall = (Method, String, Option<String>, serde_json::Value);

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<CapturedCall>>>);

async fn route(
    State(calls): State<Calls>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<serde_json::Value>) {
    let body = if body.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&body).expect("JSON body")
    };
    calls.0.lock().unwrap().push((
        method,
        uri.path().to_string(),
        uri.query().map(str::to_string),
        body,
    ));

    if uri.path().ends_with("/conflicts/abort") {
        return (StatusCode::NO_CONTENT, Json(serde_json::Value::Null));
    }

    let value = match uri.path() {
        path if path.ends_with("/git/status")
            || path.ends_with("/git/stage")
            || path.ends_with("/git/unstage")
            || path.ends_with("/git/push")
            || path.ends_with("/git/pull")
            || path.ends_with("/git/discard")
            || path.ends_with("/git/discard-files") =>
        {
            serde_json::json!({
                "status": {
                    "staged": [{"path": "src/lib.rs", "status": "modified"}],
                    "modified": [],
                    "untracked": ["notes.txt"],
                    "hasChanges": true
                },
                "currentBranch": "feature/native",
                "commitsAhead": 2,
                "commitsBehind": 1
            })
        }
        path if path.ends_with("/git/decorated-tree") => serde_json::json!({
            "status": {"staged": [], "modified": [], "untracked": [], "hasChanges": false},
            "decorations": {"files": {}, "folders": {}},
            "changedFilesTree": [],
            "currentBranch": "feature/native",
            "commitsAhead": 0,
            "commitsBehind": 0
        }),
        path if path.ends_with("/git/branches") => serde_json::json!({
            "branches": [{
                "name": "feature/native",
                "is_current": true,
                "is_remote": false,
                "last_commit_timestamp": 1_785_600_000
            }],
            "isRepository": true
        }),
        path if path.ends_with("/git/branch") => {
            serde_json::json!({"branch": "feature/native"})
        }
        path if path.ends_with("/git/commit") => {
            serde_json::json!({"commitSha": "deadbeef"})
        }
        path if path.ends_with("/git/diff") => serde_json::json!({
            "diffs": [{
                "path": "src/lib.rs",
                "diff": {
                    "change": "modified",
                    "old_path": "src/lib.rs",
                    "new_path": "src/lib.rs",
                    "old_content": "old\n",
                    "new_content": "new\n",
                    "content_omitted": false,
                    "additions": 1,
                    "deletions": 1,
                    "is_binary": false
                }
            }]
        }),
        path if path.ends_with("/diff") => serde_json::json!({
            "task_id": "11111111-1111-1111-1111-111111111111",
            "task_run_id": "22222222-2222-2222-2222-222222222222",
            "branch_name": "feature/native",
            "target_branch": "main",
            "status": "completed",
            "before_head_commit": "aaaa",
            "after_head_commit": "bbbb"
        }),
        path if path.ends_with("/merge") => serde_json::json!({
            "merge_commit": "cafebabe",
            "target_branch": "main"
        }),
        path if path.ends_with("/rebase") => serde_json::json!({
            "success": true,
            "new_base_branch": "main"
        }),
        path if path.ends_with("/branch-status") => serde_json::json!({
            "commits_ahead": 3,
            "commits_behind": 1,
            "target_branch": "main",
            "is_rebase_in_progress": false,
            "merges": [],
            "conflicted_files": ["src/conflict.rs"],
            "conflict_op": "rebase"
        }),
        "/rpc/tasks/11111111-1111-1111-1111-111111111111/merges" => {
            let merge = serde_json::json!({
                "id": "33333333-3333-3333-3333-333333333333",
                "task_id": "11111111-1111-1111-1111-111111111111",
                "merge_type": "direct",
                "target_branch_name": "main",
                "merge_commit": "cafebabe",
                "pr_number": null,
                "pr_url": null,
                "pr_status": null,
                "pr_merged_at": null,
                "pr_merge_commit_sha": null,
                "created_at": "2026-08-02T00:00:00Z",
                "reverted_at": null
            });
            serde_json::json!({"merges": [merge]})
        }
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"error": "missing"})),
            )
        }
    };
    (StatusCode::OK, Json(value))
}

#[tokio::test]
async fn project_and_run_git_and_merge_commands_keep_scope_and_payloads() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let calls = Calls::default();
            let app = Router::new().fallback(route).with_state(calls.clone());
            let (address, _server) = super::support::serve(app).await;
            let client = backend_client::native_client(address);
            let project_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".parse().unwrap();
            let task_id = "11111111-1111-1111-1111-111111111111".parse().unwrap();
            let run_id = "22222222-2222-2222-2222-222222222222".parse().unwrap();
            let project = GitScope::Project(project_id);
            let run = GitScope::Run(run_id);

            let status = client.git_status(project).await.unwrap();
            assert_eq!(status.current_branch.as_deref(), Some("feature/native"));
            assert_eq!(
                client.git_decorated_tree(run).await.unwrap().commits_ahead,
                0
            );
            assert!(client.git_branches(project).await.unwrap().is_repository);
            assert_eq!(
                client
                    .git_current_branch(run)
                    .await
                    .unwrap()
                    .branch
                    .as_deref(),
                Some("feature/native")
            );
            client
                .git_stage(project, vec!["src/lib.rs".into()])
                .await
                .unwrap();
            client
                .git_unstage(run, vec!["src/lib.rs".into()])
                .await
                .unwrap();
            assert_eq!(
                client
                    .git_commit(project, "native parity")
                    .await
                    .unwrap()
                    .commit_sha
                    .as_deref(),
                Some("deadbeef")
            );
            assert_eq!(
                client
                    .git_diff(
                        run,
                        &DiffQuery {
                            base: Some("main".into())
                        }
                    )
                    .await
                    .unwrap()
                    .diffs
                    .len(),
                1
            );
            client.git_push(project).await.unwrap();
            client.git_pull(run).await.unwrap();
            client.git_discard_all(project).await.unwrap();
            client
                .git_discard_files(run, vec!["notes.txt".into()])
                .await
                .unwrap();

            assert_eq!(client.task_diff(task_id).await.unwrap().task_run_id, run_id);
            let merge_request = MergeTaskRunRequest {
                commit_message: Some("ship".into()),
            };
            assert_eq!(
                client
                    .merge_task(task_id, &merge_request)
                    .await
                    .unwrap()
                    .target_branch,
                "main"
            );
            assert_eq!(
                client
                    .merge_run(run_id, &merge_request)
                    .await
                    .unwrap()
                    .merge_commit,
                "cafebabe"
            );
            let rebase_request = RebaseTaskRunRequest {
                new_base_branch: "main".into(),
                old_base_branch: Some("develop".into()),
            };
            assert!(
                client
                    .rebase_task(task_id, &rebase_request)
                    .await
                    .unwrap()
                    .success
            );
            assert!(
                client
                    .rebase_run(run_id, &rebase_request)
                    .await
                    .unwrap()
                    .success
            );
            let branch_status = client.run_branch_status(run_id).await.unwrap();
            assert_eq!(branch_status.conflicted_files, ["src/conflict.rs"]);
            client.abort_run_conflicts(run_id).await.unwrap();
            assert_eq!(
                client.list_task_merges(task_id).await.unwrap().merges.len(),
                1
            );
            let calls = calls.0.lock().unwrap();
            assert!(calls.iter().any(|(_, path, _, body)| {
                path == "/rpc/projects/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa/git/stage"
                    && body == &serde_json::json!({"paths": ["src/lib.rs"]})
            }));
            assert!(calls.iter().any(|(_, path, query, _)| {
                path == "/rpc/task-runs/22222222-2222-2222-2222-222222222222/git/diff"
                    && query.as_deref() == Some("base=main")
            }));
            assert!(calls.iter().any(|(_, path, _, body)| {
                path == "/rpc/task-runs/22222222-2222-2222-2222-222222222222/rebase"
                    && body["old_base_branch"] == "develop"
            }));
        })
        .await;
}

/// Delegates to the same payload table as `route`, after stalling for longer
/// than a read is allowed to take.
async fn stalled_route(
    State((calls, gate)): State<(Calls, super::support::RequestGate)>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<serde_json::Value>) {
    gate.wait().await;
    route(State(calls), method, uri, body).await
}

/// Merging, rebasing and the rest of the git mutations hand work to git in a
/// real repository, and the sidecar puts no upper bound on how long that takes:
/// a squash into a large checkout, a push over a slow link, or a write that
/// waits out SQLite's busy timeout all outlive a read. They used to go out on
/// the same client as every read, so once one crossed ten seconds the panel
/// reported a failed request while the sidecar went on to land the commit.
/// Reads keep the short leash: a stalled sidecar must not freeze the panel.
#[tokio::test]
async fn git_mutations_outlive_the_read_timeout() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let calls = Calls::default();
            let (gate, delay) = super::support::delayed_requests();
            let app = Router::new()
                .fallback(stalled_route)
                .with_state((calls, gate));
            let (address, _server) = super::support::serve(app).await;
            let client = backend_client::native_client(address);
            let task_id = "11111111-1111-1111-1111-111111111111".parse().unwrap();
            let run_id = "22222222-2222-2222-2222-222222222222".parse().unwrap();
            let project =
                GitScope::Project("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".parse().unwrap());
            let run = GitScope::Run(run_id);
            let merge_request = MergeTaskRunRequest {
                commit_message: Some("ship".into()),
            };
            let rebase_request = RebaseTaskRunRequest {
                new_base_branch: "main".into(),
                old_base_branch: None,
            };

            let (
                merged_task,
                merged_run,
                rebased_task,
                rebased_run,
                committed,
                pushed,
                pulled,
                discarded,
                discarded_files,
                aborted,
                read,
            ) = delay
                .complete_after(
                    11,
                    SIDECAR_READ_TIMEOUT + Duration::from_millis(500),
                    async {
                        tokio::join!(
                            client.merge_task(task_id, &merge_request),
                            client.merge_run(run_id, &merge_request),
                            client.rebase_task(task_id, &rebase_request),
                            client.rebase_run(run_id, &rebase_request),
                            client.git_commit(project, "native parity"),
                            client.git_push(project),
                            client.git_pull(run),
                            client.git_discard_all(project),
                            client.git_discard_files(run, vec!["notes.txt".into()]),
                            client.abort_run_conflicts(run_id),
                            client.git_status(project),
                        )
                    },
                )
                .await;

            assert_eq!(merged_task.unwrap().merge_commit, "cafebabe");
            assert_eq!(merged_run.unwrap().target_branch, "main");
            assert!(rebased_task.unwrap().success);
            assert!(rebased_run.unwrap().success);
            assert_eq!(committed.unwrap().commit_sha.as_deref(), Some("deadbeef"));
            assert_eq!(
                pushed.unwrap().current_branch.as_deref(),
                Some("feature/native")
            );
            assert_eq!(pulled.unwrap().commits_ahead, 2);
            assert_eq!(discarded.unwrap().commits_behind, 1);
            assert!(discarded_files.is_ok());
            assert!(aborted.is_ok());
            assert!(
                read.is_err(),
                "a read that outlives its timeout must still fail fast"
            );
        })
        .await;
}
