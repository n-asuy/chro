//! Black-box transcript persistence/restart fixture for the pinned sidecar.
//!
//! No coding-agent process or credentials are needed: typed RPCs create a task
//! and run, then append normalized log entries to the sidecar-owned JSONL file.

use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use backend_client::{
    start, AppendLogsRequest, BackendClient, BackendConfig, BackendHandle, CreateTaskRequest,
    CreateTaskRunRequest, LogEntry,
};

fn configured_server() -> Option<std::path::PathBuf> {
    let binary = std::env::var_os(backend_client::process::SERVER_BIN_ENV)?;
    if std::env::var_os(backend_client::process::SERVER_DB_ENV).is_some() {
        eprintln!("skipped: unset CHRO_GPUI_SERVER_DB so the test can isolate its database");
        return None;
    }
    Some(binary.into())
}

async fn start_at(binary: &Path, db_path: &Path) -> backend_client::ServerProcess {
    let mut config = BackendConfig::new(db_path.to_path_buf());
    config.binary = Some(binary.to_path_buf());
    config.health_deadline = Duration::from_secs(30);
    start(config, BackendHandle::new())
        .await
        .expect("pinned sidecar reaches ready")
}

fn append_bytes(path: &Path, bytes: &[u8]) {
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open run JSONL for crash fixture");
    file.write_all(bytes).expect("append crash fixture bytes");
    file.sync_all().expect("persist crash fixture bytes");
}

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN and an isolated database"]
async fn complete_lines_replay_after_restart_and_partial_tail_recovers_losslessly() {
    let _environment = super::support::real_server_environment().await;
    let binary = configured_server()
        .expect("set CHRO_GPUI_SERVER_BIN and unset CHRO_GPUI_SERVER_DB to run this ignored test");
    let temp = tempfile::tempdir().expect("temporary sidecar store");
    let db_path = temp.path().join("server.db");

    let mut first_process = start_at(&binary, &db_path).await;
    let client = BackendClient::new(first_process.base_url());
    let project = client
        .ensure_general_project()
        .await
        .expect("general project");
    let task = client
        .create_task(&CreateTaskRequest::titled(
            project.id,
            "transcript restart fixture",
        ))
        .await
        .expect("task created");
    let run = client
        .create_task_run(&CreateTaskRunRequest {
            task_id: task.id,
            executor: Some("claude".into()),
        })
        .await
        .expect("run created")
        .task_run;
    let durable = vec![
        LogEntry::UserPrompt("keep this prompt".into()),
        LogEntry::Stdout("complete provider line".into()),
        LogEntry::SessionId("session-restart-fixture".into()),
    ];
    client
        .append_task_run_logs(
            run.id,
            &AppendLogsRequest {
                entries: durable.clone(),
            },
        )
        .await
        .expect("append complete transcript lines");
    assert_eq!(client.task_run_logs(run.id).await.unwrap().entries, durable);
    first_process.shutdown().await.expect("first shutdown");

    let log_path = temp
        .path()
        .join("logs")
        .join("runs")
        .join(format!("{}.jsonl", run.id));
    append_bytes(&log_path, b"{\"type\":\"stderr\"");

    let mut partial_process = start_at(&binary, &db_path).await;
    let partial_client = BackendClient::new(partial_process.base_url());
    let error = partial_client
        .task_run_logs(run.id)
        .await
        .expect_err("incomplete final JSONL line stays visibly unreadable");
    assert!(
        error.to_string().contains("500"),
        "partial-tail error must cross the typed server boundary: {error:#}"
    );
    partial_process
        .shutdown()
        .await
        .expect("partial-tail shutdown");

    append_bytes(&log_path, b",\"payload\":\"recovered tail\"}\n");
    let mut recovered_process = start_at(&binary, &db_path).await;
    let recovered_client = BackendClient::new(recovered_process.base_url());
    let mut expected = durable;
    expected.push(LogEntry::Stderr("recovered tail".into()));
    assert_eq!(
        recovered_client
            .task_run_logs(run.id)
            .await
            .expect("completed tail replays after restart")
            .entries,
        expected
    );
    recovered_process
        .shutdown()
        .await
        .expect("recovered shutdown");
}
