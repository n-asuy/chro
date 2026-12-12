//! End-to-end against the real backend: create a task, send it a prompt to
//! provision a run, then subscribe to that run's log stream and observe the
//! entries the conversation view will render.
//!
//! Runs only when CHRO_GPUI_SERVER_BIN points at a server binary AND
//! CHRO_RUN_EXECUTOR_E2E=1 is set, because starting a run spawns a real coding
//! agent (network, credentials, minutes of wall clock).

use std::time::Duration;

use backend_client::{CreateTaskRequest, SendTaskMessageRequest, StreamEvent};

fn enabled() -> bool {
    std::env::var(backend_client::process::SERVER_BIN_ENV).is_ok()
        && std::env::var("CHRO_RUN_EXECUTOR_E2E").as_deref() == Ok("1")
}

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN, CHRO_E2E_BASE_URL and CHRO_RUN_EXECUTOR_E2E=1"]
async fn prompt_starts_a_run_and_logs_stream() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let _environment = super::support::real_server_environment().await;
            assert!(
                enabled(),
                "set CHRO_GPUI_SERVER_BIN and CHRO_RUN_EXECUTOR_E2E=1 to run this ignored test"
            );
            let base =
                std::env::var("CHRO_E2E_BASE_URL").expect("CHRO_E2E_BASE_URL of a running server");
            let client = backend_client::native_client(&base);

            let project = client
                .ensure_general_project()
                .await
                .expect("general project");
            let task = client
                .create_task(&CreateTaskRequest::titled(project.id, "e2e: say hello"))
                .await
                .expect("task created");

            let started = client
                .send_task_message(
                    task.id,
                    &SendTaskMessageRequest::auto("Reply with the single word: hello"),
                )
                .await
                .expect("execution started");
            eprintln!("run id: {}", started.task_run_id);

            let mut rx = client.subscribe_run_logs(started.task_run_id);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
            let mut saw_entries = false;

            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Ok(Some(StreamEvent::Snapshot(doc) | StreamEvent::Update(doc))) => {
                        let entries = doc.collection("entries");
                        if !entries.is_empty() {
                            saw_entries = true;
                            eprintln!(
                                "entries: {} latest: {}",
                                entries.len(),
                                entries[entries.len() - 1]
                            );
                        }
                    }
                    Ok(Some(StreamEvent::Frame(frame))) => eprintln!("frame: {frame:?}"),
                    Ok(Some(StreamEvent::Finished)) => {
                        eprintln!("run finished");
                        break;
                    }
                    Ok(Some(StreamEvent::Disconnected(err))) => eprintln!("disconnected: {err}"),
                    Ok(None) | Err(_) => break,
                }
            }

            assert!(saw_entries, "the run produced no log entries");
        })
        .await;
}
