//! Starting a run is bounded by repo-sized work on disk, not by the network:
//! the backend cuts a worktree, materializes skills and spawns the executor
//! before it answers. On a large repository that routinely outlasts the
//! timeout used for cheap RPC, and a client that gives up there reports a
//! failure for a session that is already running.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};

/// Longer than the timeout that guards ordinary RPC, shorter than any bound a
/// run start should honour.
const PROVISIONING_DELAY: Duration = Duration::from_secs(11);

const TASK_ID: &str = "6b7248a4-d95a-43e6-8206-e3a14daac4d8";
const RUN_ID: &str = "66dd9bc4-c05a-43e1-a777-6702ddf72413";

async fn slow_start(
    State(gate): State<super::support::RequestGate>,
    Path(task_id): Path<String>,
) -> impl IntoResponse {
    gate.wait().await;
    Json(serde_json::json!({
        "execution_id": "9b2790b2-c9c7-42e7-99c7-02eb84d4ef27",
        "task_run_id": RUN_ID,
        "task_id": task_id,
        "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
        "executor_session_id": "ff9d8daa-3067-44e8-ab51-b5ae0d8a12e6",
        "task_slug": "tDJjdxaR",
        "task_run_slug": "run-a"
    }))
}

async fn serve_slow_backend(gate: super::support::RequestGate) -> String {
    let router = Router::new()
        .route("/rpc/tasks/:id/messages", post(slow_start))
        .with_state(gate);
    let (addr, _server) = super::support::serve(router).await;
    addr
}

#[tokio::test]
async fn a_slow_run_start_still_returns_its_started_execution() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let (gate, delay) = super::support::delayed_requests();
            let client = backend_client::native_client(serve_slow_backend(gate).await);
            let task_id = TASK_ID.parse().unwrap();

            let request = backend_client::SendTaskMessageRequest::auto("ship it");
            let started = delay
                .complete_after(
                    1,
                    PROVISIONING_DELAY,
                    client.send_task_message(task_id, &request),
                )
                .await
                .expect("a run start that provisions a worktree is not an RPC timeout");

            assert_eq!(started.task_id, task_id);
            assert_eq!(started.task_run_id, RUN_ID.parse().unwrap());
        })
        .await;
}
