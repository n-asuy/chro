//! The parity fixture import against the real server binary: present and
//! deterministic with the `parity-fixture` feature, absent without it.

use std::path::Path;

use serde_json::{json, Value};

use super::support::Server;

const ROUTE: &str = "/rpc/parity/fixture";
const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const PARENT_TASK: &str = "00000000-0000-4000-8000-000000000011";
const ARCHIVED_TASK: &str = "00000000-0000-4000-8000-000000000012";
const FIRST_RUN: &str = "00000000-0000-4000-8000-000000000021";
const SECOND_RUN: &str = "00000000-0000-4000-8000-000000000022";
const FIRST_SESSION: &str = "00000000-0000-4000-8000-000000000031";
const SECOND_SESSION: &str = "00000000-0000-4000-8000-000000000032";
fn fixture() -> Value {
    json!({
        "format": 1,
        "clock": "2026-12-04T09:00:00Z",
        "projects": [{
            "id": PROJECT,
            "slug": "fixture",
            "name": "Fixture",
            "repository": "repo",
            "badge_color": "teal",
            "created_at": "2026-12-01T08:00:00Z",
            "updated_at": "2026-12-01T08:00:00Z"
        }],
        "tasks": [
            {
                "id": PARENT_TASK,
                "slug": "greet",
                "project_id": PROJECT,
                "title": "Greet in Japanese",
                "prompt": "Make the greeting Japanese",
                "status": "completed",
                "branch": "ch/greet",
                "worktree": "worktrees/greet",
                "sort_order": 1,
                "last_executor": "CLAUDE_CODE",
                "last_summary": "Greeting now says こんにちは",
                "title_pinned": true,
                "note": "ready for review",
                "icon": "sparkle",
                "created_at": "2026-12-02T10:00:00Z",
                "updated_at": "2026-12-02T10:05:00Z"
            },
            {
                "id": ARCHIVED_TASK,
                "slug": "old",
                "project_id": PROJECT,
                "parent_task_id": PARENT_TASK,
                "title": "Archived follow-up",
                "status": "cancelled",
                "archived_at": "2026-12-03T11:00:00Z",
                "archive_reason": "manual",
                "created_at": "2026-12-03T10:00:00Z",
                "updated_at": "2026-12-03T11:00:00Z"
            }
        ],
        "runs": [
            {
                "id": FIRST_RUN,
                "slug": "greet-1",
                "task_id": PARENT_TASK,
                "status": "completed",
                "run_reason": "desktop",
                "executor_action": "CLAUDE_CODE",
                "executor_label": "CLAUDE_CODE",
                "exit_code": 0,
                "branch_name": "ch/greet",
                "target_branch": "main",
                "workspace": "worktrees/greet",
                "started_at": "2026-12-02T10:00:01Z",
                "completed_at": "2026-12-02T10:04:59Z",
                "created_at": "2026-12-02T10:00:00Z",
                "updated_at": "2026-12-02T10:04:59Z",
                "log": [
                    { "type": "user_prompt", "payload": "Make the greeting Japanese" },
                    { "type": "stdout", "payload": "{\"type\":\"result\",\"result\":\"done\"}" },
                    { "type": "finished" }
                ]
            },
            {
                "id": SECOND_RUN,
                "slug": "old-1",
                "task_id": ARCHIVED_TASK,
                "status": "failed",
                "exit_code": 1,
                "created_at": "2026-12-03T10:00:00Z",
                "updated_at": "2026-12-03T10:01:00Z"
            }
        ],
        "sessions": [
            {
                "id": FIRST_SESSION,
                "task_id": PARENT_TASK,
                "run_id": FIRST_RUN,
                "external_session_id": "external-1",
                "prompt": "Make the greeting Japanese",
                "summary": "Greeting now says こんにちは",
                "created_at": "2026-12-02T10:00:00Z",
                "updated_at": "2026-12-02T10:04:59Z"
            },
            {
                "id": SECOND_SESSION,
                "task_id": ARCHIVED_TASK,
                "run_id": SECOND_RUN,
                "handoff_from_session_id": FIRST_SESSION,
                "created_at": "2026-12-03T10:00:00Z",
                "updated_at": "2026-12-03T10:01:00Z"
            }
        ]
    })
}

async fn post_fixture(
    runtime: &server_contract::operator::runtime_file::RuntimeFile,
    body: &Value,
) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}{ROUTE}", runtime.url))
        .bearer_auth(&runtime.owner_token)
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn open(directory: &Path) -> sqlx::SqlitePool {
    sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        directory.join("db.sqlite").display()
    ))
    .await
    .unwrap()
}

#[cfg(feature = "parity-fixture")]
mod enabled {
    use super::*;

    const HELD_TASK: &str = "00000000-0000-4000-8000-000000000013";
    const HELD_RUN: &str = "00000000-0000-4000-8000-000000000023";
    const HELD_SESSION: &str = "00000000-0000-4000-8000-000000000033";

    /// The fixture plus one session whose latest run waits for an approval.
    fn fixture_with_held_run() -> Value {
        let mut document = fixture();
        document["tasks"].as_array_mut().unwrap().push(json!({
            "id": HELD_TASK,
            "slug": "held",
            "project_id": PROJECT,
            "title": "Waiting for approval",
            "status": "in_progress",
            "created_at": "2026-12-04T08:00:00Z",
            "updated_at": "2026-12-04T08:00:05Z"
        }));
        document["runs"].as_array_mut().unwrap().push(json!({
            "id": HELD_RUN,
            "slug": "held-1",
            "task_id": HELD_TASK,
            "status": "running",
            "awaiting_approval": true,
            "executor_action": "CLAUDE_CODE",
            "executor_label": "CLAUDE_CODE",
            "started_at": "2026-12-04T08:00:01Z",
            "created_at": "2026-12-04T08:00:00Z",
            "updated_at": "2026-12-04T08:00:05Z",
            "log": [{ "type": "user_prompt", "payload": "Show the git status" }]
        }));
        document["sessions"].as_array_mut().unwrap().push(json!({
            "id": HELD_SESSION,
            "task_id": HELD_TASK,
            "run_id": HELD_RUN,
            "prompt": "Show the git status",
            "created_at": "2026-12-04T08:00:00Z",
            "updated_at": "2026-12-04T08:00:05Z"
        }));
        document
    }

    /// Every table the import writes.
    const IMPORTED_TABLES: [&str; 5] = [
        "project_records",
        "agent_profiles",
        "task_records",
        "task_runs",
        "task_sessions",
    ];

    /// Each row of `table` as SQL literals (`quote()`), columns in schema
    /// order, rows by id, with the profile directory written as `<profile>`.
    async fn dump(pool: &sqlx::SqlitePool, table: &str, profile: &Path) -> Vec<String> {
        let columns: Vec<String> =
            sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .fetch_all(pool)
                .await
                .unwrap();
        let select = columns
            .iter()
            .map(|column| format!("'{column}=' || quote(\"{column}\")"))
            .collect::<Vec<_>>()
            .join(" || ' ' || ");
        let rows: Vec<String> =
            sqlx::query_scalar(&format!("SELECT {select} FROM {table} ORDER BY id"))
                .fetch_all(pool)
                .await
                .unwrap();
        let profile = profile.to_str().unwrap();
        rows.into_iter()
            .map(|row| row.replace(profile, "<profile>"))
            .collect()
    }

    async fn materialize(directory: &Path) -> Vec<Vec<String>> {
        let (server, runtime) = Server::start(directory, false).await;
        let response = post_fixture(&runtime, &fixture()).await;
        assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
        let report: Value = response.json().await.unwrap();
        assert_eq!(
            report,
            json!({ "projects": 1, "tasks": 2, "runs": 2, "sessions": 2, "log_entries": 3 })
        );

        let logs: Value = reqwest::Client::new()
            .get(format!("{}/rpc/task-runs/{FIRST_RUN}/logs", runtime.url))
            .bearer_auth(&runtime.owner_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(logs["entries"], fixture()["runs"][0]["log"]);

        let again = post_fixture(&runtime, &fixture()).await;
        assert_eq!(again.status(), 400, "a second import must be refused");
        drop(server);

        let pool = open(directory).await;
        let mut tables = Vec::new();
        for table in IMPORTED_TABLES {
            tables.push(dump(&pool, table, directory).await);
        }
        pool.close().await;
        tables
    }

    async fn dump_all(directory: &Path) -> Vec<Vec<String>> {
        let pool = open(directory).await;
        let mut tables = Vec::new();
        for table in IMPORTED_TABLES {
            tables.push(dump(&pool, table, directory).await);
        }
        pool.close().await;
        tables
    }

    /// The run P's approval scenes need: Running with no agent, kept by a
    /// restarted server's startup cleanup, and followed live so an approval
    /// created for it reaches the client's log stream.
    #[tokio::test]
    async fn a_run_held_for_approval_survives_a_restart_and_streams_its_approvals() {
        let directory = tempfile::tempdir().unwrap();
        let (server, runtime) = Server::start(directory.path(), false).await;
        let response = post_fixture(&runtime, &fixture_with_held_run()).await;
        assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
        drop(server);
        let imported = dump_all(directory.path()).await;

        // The capture server is a fresh process on the same profile. The
        // killed importer never retired its runtime file; without removing
        // it, `Server::start` would return the dead server's address before
        // the new one has run its startup sweep.
        std::fs::remove_file(directory.path().join("runtime.json")).unwrap();
        // Startup housekeeping flags runs whose worktree is missing; the
        // parity harness creates the fixture's worktrees, so does this test.
        std::fs::create_dir_all(directory.path().join("worktrees/greet")).unwrap();
        let (_server, runtime) = Server::start(directory.path(), false).await;
        assert_eq!(dump_all(directory.path()).await, imported);
        let pool = open(directory.path()).await;
        let run = db::models::TaskRun::get(&pool, HELD_RUN.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(run.status, db::types::RunStatus::Running);
        assert_eq!(run.completed_at, None);
        let task = db::models::TaskRecord::get(&pool, HELD_TASK.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(task.status, db::types::TaskStatus::InProgress);
        assert_eq!(
            task.active_session_id.map(|id| id.to_string()).as_deref(),
            Some(HELD_SESSION)
        );
        pool.close().await;

        let approval: Value = reqwest::Client::new()
            .post(format!("{}/rpc/approvals", runtime.url))
            .bearer_auth(&runtime.owner_token)
            .json(&json!({
                "task_run_id": HELD_RUN,
                "tool_name": "Bash",
                "tool_input": { "command": "git status" }
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let approval_id = approval["id"].as_str().unwrap().to_owned();

        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!(
            "{}/streams/task-runs/{HELD_RUN}/logs",
            runtime.url.replace("http://", "ws://")
        )
        .into_client_request()
        .unwrap();
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", runtime.owner_token).parse().unwrap(),
        );
        let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        // Read the stream the way the client does: decode each frame and
        // keep the approval records and conversation entries it carries.
        let mut approvals: Vec<server_contract::ApprovalRecord> = Vec::new();
        let mut entry_texts: Vec<String> = Vec::new();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(message) = socket.next().await {
                let text = message.unwrap().into_text().unwrap();
                let Some(server_contract::StreamFrame::JsonPatch(patch)) =
                    server_contract::StreamFrame::decode(&text)
                else {
                    continue;
                };
                for operation in patch.as_array().into_iter().flatten() {
                    let path = operation["path"].as_str().unwrap_or_default();
                    if path.starts_with("/approvals/") {
                        approvals.push(serde_json::from_value(operation["value"].clone()).unwrap());
                    } else if path.starts_with("/entries/") {
                        entry_texts.push(operation["value"].to_string());
                    }
                }
                let has_prompt = entry_texts
                    .iter()
                    .any(|entry| entry.contains("Show the git status"));
                if has_prompt && !approvals.is_empty() {
                    break;
                }
            }
        })
        .await;
        assert!(
            entry_texts
                .iter()
                .any(|entry| entry.contains("Show the git status")),
            "the held run's own log never reached its live stream: {entry_texts:?}"
        );
        assert_eq!(
            approvals
                .iter()
                .map(|record| record.id.as_str())
                .collect::<Vec<_>>(),
            [approval_id.as_str()],
            "the approval never reached the run's live log stream"
        );
        assert_eq!(
            approvals[0].status,
            server_contract::ApprovalStatus::Pending
        );
        assert_eq!(approvals[0].task_run_id.to_string(), HELD_RUN);
    }

    #[tokio::test]
    async fn importing_into_two_fresh_profiles_gives_identical_rows() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_rows = materialize(first.path()).await;
        let second_rows = materialize(second.path()).await;
        assert_eq!(first_rows, second_rows);
        let counts: Vec<usize> = first_rows.iter().map(Vec::len).collect();
        assert_eq!(counts, [1, 1, 2, 2, 2]);

        let first_log = std::fs::read(first.path().join(format!("logs/runs/{FIRST_RUN}.jsonl")));
        let second_log = std::fs::read(second.path().join(format!("logs/runs/{FIRST_RUN}.jsonl")));
        assert_eq!(first_log.unwrap(), second_log.unwrap());
    }

    #[tokio::test]
    async fn ids_timestamps_and_paths_are_stored_as_given() {
        let directory = tempfile::tempdir().unwrap();
        let (server, runtime) = Server::start(directory.path(), false).await;
        let response = post_fixture(&runtime, &fixture()).await;
        assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
        drop(server);
        let pool = open(directory.path()).await;
        let profile = directory.path();

        let project = db::models::ProjectRecord::get(&pool, PROJECT.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(project.slug.as_deref(), Some("fixture"));
        assert_eq!(project.badge_color.as_deref(), Some("teal"));
        assert_eq!(
            project.git_repo_path,
            profile.join("repo").to_str().unwrap()
        );
        assert_eq!(project.created_at.to_rfc3339(), "2026-12-01T08:00:00+00:00");

        let parent = db::models::TaskRecord::get(&pool, PARENT_TASK.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(
            parent.worktree_path.as_deref(),
            profile.join("worktrees/greet").to_str()
        );
        assert_eq!(parent.note.as_deref(), Some("ready for review"));
        assert_eq!(parent.icon.as_deref(), Some("sparkle"));
        assert!(parent.title_pinned);
        assert_eq!(parent.updated_at.to_rfc3339(), "2026-12-02T10:05:00+00:00");

        let archived = db::models::TaskRecord::get(&pool, ARCHIVED_TASK.parse().unwrap())
            .await
            .unwrap();
        assert!(archived.is_archived());
        assert_eq!(archived.parent_task_id, Some(parent.id));
        assert_eq!(
            archived.archived_at.map(|at| at.to_rfc3339()).as_deref(),
            Some("2026-12-03T11:00:00+00:00")
        );
        assert_eq!(
            archived.archive_reason,
            Some(db::types::ArchiveReason::Manual)
        );

        let run = db::models::TaskRun::get(&pool, FIRST_RUN.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(run.status, db::types::RunStatus::Completed);
        assert_eq!(
            run.workspace_path.as_deref(),
            profile.join("worktrees/greet").to_str()
        );
        assert_eq!(run.container_ref, run.workspace_path);
        assert_eq!(
            run.completed_at.map(|at| at.to_rfc3339()).as_deref(),
            Some("2026-12-02T10:04:59+00:00")
        );

        let sessions = db::models::TaskSession::list_all(&pool).await.unwrap();
        let handoff = sessions
            .iter()
            .find(|session| session.id.to_string() == SECOND_SESSION)
            .unwrap();
        assert_eq!(
            handoff.handoff_from_session_id.map(|id| id.to_string()),
            Some(FIRST_SESSION.to_string())
        );
        assert_eq!(handoff.agent_profile_id, uuid::Uuid::from_u128(0x42));
        let profile_created: String = sqlx::query_scalar("SELECT created_at FROM agent_profiles")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(
            profile_created.starts_with("2026-12-04"),
            "{profile_created}"
        );
    }

    #[tokio::test]
    async fn an_invalid_document_imports_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let (server, runtime) = Server::start(directory.path(), false).await;
        let mut escaping = fixture();
        escaping["projects"][0]["repository"] = json!("../outside");
        let response = post_fixture(&runtime, &escaping).await;
        assert_eq!(response.status(), 400);
        let mut running = fixture();
        running["runs"][1]["status"] = json!("running");
        let response = post_fixture(&runtime, &running).await;
        assert_eq!(response.status(), 400);
        drop(server);
        let pool = open(directory.path()).await;
        let projects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM project_records")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(projects, 0);
    }
}

/// Builds without the feature (every release build) have no import route:
/// the request falls through to the web bundle fallback, which refuses
/// anything but GET and HEAD, and nothing is written.
#[cfg(not(feature = "parity-fixture"))]
#[tokio::test]
async fn the_import_route_is_absent_without_the_feature() {
    let directory = tempfile::tempdir().unwrap();
    let (server, runtime) = Server::start(directory.path(), false).await;
    let response = post_fixture(&runtime, &fixture()).await;
    assert_eq!(response.status(), 405);
    drop(server);
    let pool = open(directory.path()).await;
    let projects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM project_records")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(projects, 0);
}
