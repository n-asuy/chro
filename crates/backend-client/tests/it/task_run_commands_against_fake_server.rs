use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use backend_client::{
    AppendLogsRequest, BackendClient, CreateTaskRunRequest, LogEntry, StartExecutionProcessRequest,
    StartExecutionSessionRequest, UpdateGitRequest, UpdateStatusRequest,
};

const PROJECT_ID: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const TASK_ID: &str = "11111111-1111-1111-1111-111111111111";
const RUN_ID: &str = "22222222-2222-2222-2222-222222222222";
const EXECUTION_ID: &str = "33333333-3333-3333-3333-333333333333";
const SESSION_ID: &str = "44444444-4444-4444-4444-444444444444";
const IMAGE_ID: &str = "55555555-5555-5555-5555-555555555555";

#[derive(Debug, Clone, PartialEq)]
struct CapturedCall {
    method: Method,
    path: String,
    query: Option<String>,
    body: serde_json::Value,
}

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<CapturedCall>>>);

fn run_json() -> serde_json::Value {
    serde_json::json!({
        "id": RUN_ID,
        "slug": "run-1",
        "task_id": TASK_ID,
        "execution_mode": "local",
        "status": "running",
        "run_reason": "follow_up",
        "executor_action": null,
        "executor_action_type": null,
        "exit_code": null,
        "dropped": false,
        "before_head_commit": "aaaa",
        "after_head_commit": null,
        "branch_name": "feature/native",
        "target_branch": "main",
        "container_ref": "/tmp/worktree",
        "workspace_path": "/tmp/repo",
        "executor_label": "Claude",
        "resume_session_id": null,
        "worktree_deleted": false,
        "executor_job_id": null,
        "s3_prefix": null,
        "logs_uri": null,
        "summary_uri": null,
        "diffs_prefix": null,
        "logs_retrieval_failed": false,
        "started_at": "2026-08-02T00:00:00Z",
        "completed_at": null,
        "created_at": "2026-08-02T00:00:00Z",
        "updated_at": "2026-08-02T00:00:00Z"
    })
}

fn execution_json() -> serde_json::Value {
    serde_json::json!({
        "id": EXECUTION_ID,
        "task_attempt_id": RUN_ID,
        "run_reason": "follow_up",
        "status": "running",
        "exit_code": null,
        "executor": "claude",
        "resume_from_session_id": null,
        "before_head_commit": "aaaa",
        "after_head_commit": null,
        "started_at": "2026-08-02T00:00:00Z",
        "completed_at": null,
        "created_at": "2026-08-02T00:00:00Z",
        "updated_at": "2026-08-02T00:00:00Z"
    })
}

fn task_json() -> serde_json::Value {
    serde_json::json!({
        "id": TASK_ID,
        "slug": "task-1",
        "project_id": PROJECT_ID,
        "parent_task_id": null,
        "title": "Port task execution",
        "description": null,
        "status": "in_progress",
        "due_at": null,
        "branch": "feature/native",
        "worktree_path": "/tmp/worktree",
        "worktree_deleted": false,
        "active_session_id": SESSION_ID,
        "awaiting_input": false,
        "created_at": "2026-08-02T00:00:00Z",
        "updated_at": "2026-08-02T00:00:00Z",
        "sort_order": 0,
        "last_executor": "claude",
        "last_summary": null,
        "forked_from_title": null,
        "delegated_from_title": null
    })
}

fn started_execution_json() -> serde_json::Value {
    serde_json::json!({
        "execution_id": EXECUTION_ID,
        "task_run_id": RUN_ID,
        "task_id": TASK_ID,
        "project_id": PROJECT_ID,
        "executor_session_id": SESSION_ID,
        "task_slug": "task-1",
        "task_run_slug": "run-1"
    })
}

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
    calls.0.lock().unwrap().push(CapturedCall {
        method: method.clone(),
        path: uri.path().to_owned(),
        query: uri.query().map(str::to_owned),
        body,
    });

    let value = match (method, uri.path()) {
        (Method::POST, "/rpc/executions/claude") => started_execution_json(),
        (Method::POST, "/rpc/task-runs") => serde_json::json!({"task_run": run_json()}),
        (Method::PATCH, path) if path == format!("/rpc/task-runs/{RUN_ID}/git") => {
            serde_json::json!({"task_run": run_json()})
        }
        (Method::POST, path) if path == format!("/rpc/task-runs/{RUN_ID}/executions") => {
            serde_json::json!({"execution": execution_json()})
        }
        (Method::PATCH, path) if path == format!("/rpc/task-runs/{RUN_ID}/status") => {
            serde_json::json!({"execution": execution_json()})
        }
        (Method::GET, path) if path == format!("/rpc/task-runs/{RUN_ID}/logs") => {
            serde_json::json!({"entries": [
                {"type": "stdout", "payload": "building"},
                {"type": "session_id", "payload": SESSION_ID}
            ]})
        }
        (Method::POST, path) if path == format!("/rpc/task-runs/{RUN_ID}/logs") => {
            return (StatusCode::NO_CONTENT, Json(serde_json::Value::Null));
        }
        (Method::GET, path) if path == format!("/rpc/tasks/{TASK_ID}/transcript") => {
            serde_json::json!({"task_id": TASK_ID, "markdown": "# Transcript"})
        }
        (Method::GET, path) if path == format!("/rpc/tasks/{TASK_ID}/runs") => {
            serde_json::json!({"runs": [run_json()]})
        }
        (Method::GET, path) if path == format!("/rpc/projects/{PROJECT_ID}/active-run") => {
            serde_json::json!({"task_run": run_json(), "task": task_json()})
        }
        (Method::GET, path) if path == format!("/rpc/task-runs/{RUN_ID}/branches") => {
            serde_json::json!({"branches": [{
                "name": "feature/native",
                "is_current": true,
                "is_remote": false,
                "last_commit_timestamp": 1_785_600_000_i64
            }]})
        }
        (Method::GET, path) if path == format!("/rpc/tasks/{TASK_ID}/images") => {
            serde_json::json!({"images": [{
                "id": IMAGE_ID,
                "file_path": "/tmp/image.png",
                "original_name": "image.png",
                "mime_type": "image/png",
                "size_bytes": 4096,
                "hash": "sha256-image",
                "created_at": "2026-08-02T00:00:00Z",
                "updated_at": "2026-08-02T00:00:00Z"
            }]})
        }
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"error": "missing fake route"})),
            );
        }
    };
    (StatusCode::OK, Json(value))
}

#[tokio::test]
async fn task_run_commands_preserve_every_original_route_and_payload() {
    let calls = Calls::default();
    let app = Router::new().fallback(route).with_state(calls.clone());
    let (address, _server) = super::support::serve(app).await;

    let client = BackendClient::new(address);
    let project_id = PROJECT_ID.parse().unwrap();
    let task_id = TASK_ID.parse().unwrap();
    let run_id = RUN_ID.parse().unwrap();
    let run_uuid = RUN_ID.parse().unwrap();
    let image_id = IMAGE_ID.parse().unwrap();

    let started = client
        .start_execution_session(&StartExecutionSessionRequest {
            execution_location: None,
            prompt: "Implement the port".into(),
            workspace_path: "/tmp/repo".into(),
            resume_session_id: None,
            force_new_attempt: Some(true),
            task_id: Some(task_id),
            executor_profile_id: None,
            image_ids: Some(vec![image_id]),
            use_worktree: Some(true),
            target_branch: Some("main".into()),
            selected_skill_ids: vec!["skill:rust".into()],
            context_refs: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(started.task_run_id, run_id);

    let created = client
        .create_task_run(&CreateTaskRunRequest {
            task_id,
            executor: Some("claude".into()),
        })
        .await
        .unwrap();
    assert_eq!(created.task_run.id, run_id);

    client
        .update_task_run_git(
            run_id,
            &UpdateGitRequest {
                branch: Some("feature/native".into()),
                target_branch: Some("main".into()),
                container_ref: Some("/tmp/worktree".into()),
                workspace_path: Some("/tmp/repo".into()),
            },
        )
        .await
        .unwrap();
    client
        .start_execution_process(
            run_id,
            &StartExecutionProcessRequest {
                task_attempt_id: run_uuid,
                run_reason: Some("follow_up".into()),
                executor: Some("claude".into()),
                resume_session_id: None,
            },
        )
        .await
        .unwrap();
    client
        .update_execution_status(
            run_id,
            &UpdateStatusRequest {
                status: backend_client::RunStatus::Running,
                exit_code: None,
            },
        )
        .await
        .unwrap();

    assert_eq!(client.task_run_logs(run_id).await.unwrap().entries.len(), 2);
    client
        .append_task_run_logs(
            run_id,
            &AppendLogsRequest {
                entries: vec![LogEntry::Stdout("hello".into()), LogEntry::Finished],
            },
        )
        .await
        .unwrap();
    assert_eq!(
        client.task_transcript(task_id).await.unwrap().markdown,
        "# Transcript"
    );
    assert_eq!(client.list_task_runs(task_id).await.unwrap().runs.len(), 1);
    assert_eq!(
        client.latest_active_run(project_id).await.unwrap().task.id,
        task_id
    );
    assert_eq!(
        client.task_run_branches(run_id).await.unwrap().branches[0].name,
        "feature/native"
    );
    assert_eq!(
        client.list_task_images(task_id).await.unwrap().images[0].id,
        image_id
    );

    let calls = calls.0.lock().unwrap();
    assert_eq!(calls.len(), 12);
    let expected = [
        (Method::POST, "/rpc/executions/claude".to_owned()),
        (Method::POST, "/rpc/task-runs".to_owned()),
        (Method::PATCH, format!("/rpc/task-runs/{RUN_ID}/git")),
        (Method::POST, format!("/rpc/task-runs/{RUN_ID}/executions")),
        (Method::PATCH, format!("/rpc/task-runs/{RUN_ID}/status")),
        (Method::GET, format!("/rpc/task-runs/{RUN_ID}/logs")),
        (Method::POST, format!("/rpc/task-runs/{RUN_ID}/logs")),
        (Method::GET, format!("/rpc/tasks/{TASK_ID}/transcript")),
        (Method::GET, format!("/rpc/tasks/{TASK_ID}/runs")),
        (
            Method::GET,
            format!("/rpc/projects/{PROJECT_ID}/active-run"),
        ),
        (Method::GET, format!("/rpc/task-runs/{RUN_ID}/branches")),
        (Method::GET, format!("/rpc/tasks/{TASK_ID}/images")),
    ];
    for (call, (method, path)) in calls.iter().zip(expected) {
        assert_eq!(call.method, method);
        assert_eq!(call.path, path);
        assert_eq!(call.query, None);
    }

    assert_eq!(
        calls[2].body,
        serde_json::json!({
            "branch": "feature/native",
            "target_branch": "main",
            "container_ref": "/tmp/worktree",
            "workspace_path": "/tmp/repo"
        })
    );
    assert_eq!(
        calls[6].body,
        serde_json::json!({
            "entries": [
                {"type": "stdout", "payload": "hello"},
                {"type": "finished"}
            ]
        })
    );
}
