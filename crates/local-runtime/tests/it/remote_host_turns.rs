//! Turns on a remote host, end to end against a stand-in host: the run is
//! started through its API, its events become the conversation, approvals
//! go through the approvals service and back, Stop stops the host's run, a
//! dropped stream resumes where it left off (or, once the host dropped the
//! run's events, is followed by polling), and a host gone past the lease
//! fails the turn. Delegation can put the child session on a host.

use std::{path::PathBuf, sync::Arc, time::Duration};

use approvals::{ApprovalActor, ApprovalResponse, ApprovalStatus};
use db::{
    models::{SessionLocation, TaskContextRef, TaskRecord, TaskRun},
    types::RunStatus,
};
use executors::executors::{hermes::Hermes, StandardCodingAgentExecutor};
use local_runtime::{
    remote_host::{RemoteHosts, RemoteTurnTiming},
    LocalRuntime,
};
use local_runtime::{
    ExecutionSessionStart, RuntimeError, SendTaskMessageParams, StartExecutionSessionParams,
    TaskService, WhenBusy,
};
use log_types::{fold_conversation_patches, LogEntry, NormalizedEntry, NormalizedEntryType};
use serde_json::{json, Value};
use server_contract::{
    BaseCodingAgent, ExecutionLocation, ExecutorProfileId, RemoteHostId, UpdateRemoteHost,
};

use super::{fake_hermes::FakeHermes, support};

struct Setup {
    _environment: support::Environment,
    _temp: tempfile::TempDir,
    runtime: LocalRuntime,
    host: FakeHermes,
    host_id: RemoteHostId,
    repo: PathBuf,
}

fn fast() -> RemoteTurnTiming {
    RemoteTurnTiming {
        first_retry: Duration::from_millis(20),
        max_retry: Duration::from_millis(60),
        lease: Duration::from_secs(60),
        stale_stream: Duration::from_secs(10),
    }
}

async fn setup(timing: RemoteTurnTiming) -> Setup {
    let temp = tempfile::tempdir().unwrap();
    let environment = support::environment().await;
    support::configure(&temp);
    let runtime = support::bootstrap_runtime(&temp).await;
    runtime.use_remote_hosts(
        RemoteHosts::new(
            temp.path().join("remote-hosts.json"),
            Arc::new(support::MemoryCredentials::default()),
        )
        .with_timing(timing),
    );
    let host = FakeHermes::start("sk-test").await;
    let host_id = runtime
        .remote_hosts()
        .add("ops-box", &host.url, "sk-test")
        .await
        .unwrap()
        .id;
    let repo = temp.path().join("repo");
    support::init_repo(&repo);
    std::fs::write(repo.join("README.md"), "repo\n").unwrap();
    support::git(&repo, &["add", "-A"]);
    support::git(&repo, &["commit", "-q", "-m", "base"]);
    Setup {
        _environment: environment,
        _temp: temp,
        runtime,
        host,
        host_id,
        repo,
    }
}

fn on_host(s: &Setup, prompt: &str) -> StartExecutionSessionParams {
    StartExecutionSessionParams {
        execution_location: Some(ExecutionLocation::RemoteHost(s.host_id)),
        prompt: Some(prompt.into()),
        workspace_path: s.repo.clone(),
        resume_session_id: None,
        force_new_attempt: None,
        task_id: None,
        create_task_id: None,
        executor_profile_id: None,
        image_ids: None,
        use_worktree: None,
        target_branch: None,
        selected_skill_ids: Vec::new(),
        context_refs: Vec::new(),
    }
}

async fn start(s: &Setup, prompt: &str) -> ExecutionSessionStart {
    TaskService::new(&s.runtime)
        .start_execution_session(on_host(s, prompt))
        .await
        .unwrap()
}

async fn finished(runtime: &LocalRuntime, run_id: uuid::Uuid) -> TaskRun {
    for _ in 0..1000 {
        let run = TaskRun::get(runtime.db().pool(), run_id).await.unwrap();
        if matches!(
            run.status,
            RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
        ) && !runtime.cloud_run_active(run_id).await
        {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("run {run_id} never finished");
}

/// The run's conversation as the app replays it for a Hermes run.
async fn conversation(runtime: &LocalRuntime, run_id: uuid::Uuid) -> Vec<NormalizedEntry> {
    let logs = runtime.fetch_logs(run_id).await.unwrap();
    let replay = Hermes::default().replay_log_entries(&logs, std::path::Path::new("."));
    let patches: Vec<&Value> = replay
        .iter()
        .filter_map(|entry| match entry {
            LogEntry::JsonPatch(patch) => Some(patch),
            _ => None,
        })
        .collect();
    fold_conversation_patches(patches)
}

fn assistant(entries: &[NormalizedEntry]) -> Option<&str> {
    entries
        .iter()
        .rev()
        .find(|e| e.entry_type == NormalizedEntryType::AssistantMessage)
        .map(|e| e.content.as_str())
}

#[tokio::test]
async fn a_turn_runs_on_the_host_and_a_follow_up_continues_its_conversation() {
    let s = setup(fast()).await;
    let started = start(&s, "Check the disk").await;
    let run_id = started.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    let body = &s.host.runs()[0];
    assert!(body["input"].as_str().unwrap().contains("Check the disk"));
    assert_eq!(body["session_id"], json!(started.task.id.to_string()));
    assert!(body.get("conversation_history").is_none());
    assert!(
        !body.to_string().contains("sk-test"),
        "the key never rides in the prompt"
    );

    for event in [
        json!({"event": "message.delta", "delta": "Disk is "}),
        json!({"event": "tool.started", "tool": "terminal", "preview": "df -h"}),
        json!({"event": "tool.completed", "tool": "terminal", "duration": 0.1, "error": false}),
        json!({"event": "message.delta", "delta": "at 40%."}),
        json!({"event": "run.completed", "output": "at 40%.", "usage": {"total_tokens": 5}}),
    ] {
        s.host.send(&remote, event);
    }
    let run = finished(&s.runtime, run_id).await;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.executor_job_id.as_deref(), Some(remote.as_str()));
    assert_eq!(run.branch_name, None, "a host turn has no branch");
    let agent = run.executor.as_ref().unwrap();
    assert_eq!(agent.executor, BaseCodingAgent::Hermes);
    assert_eq!(
        SessionLocation::get(s.runtime.db().pool(), started.task.id)
            .await
            .unwrap(),
        Some(ExecutionLocation::RemoteHost(s.host_id))
    );
    let entries = conversation(&s.runtime, run_id).await;
    assert_eq!(entries[0].entry_type, NormalizedEntryType::UserMessage);
    assert_eq!(entries[1].content, "Disk is ");
    assert!(matches!(
        &entries[2].entry_type,
        NormalizedEntryType::ToolUse { status, .. } if *status == log_types::ToolStatus::Success
    ));
    assert_eq!(assistant(&entries), Some("at 40%."));

    // The next message continues the host's conversation by its key; the
    // host keeps the earlier exchange.
    let next = TaskService::new(&s.runtime)
        .send_task_message(SendTaskMessageParams::text(
            started.task.id,
            "And memory?".into(),
        ))
        .await
        .unwrap();
    let remote = s.host.wait_for_run(2).await;
    let body = &s.host.runs()[1];
    assert_eq!(body["session_id"], json!(started.task.id.to_string()));
    assert!(body.get("conversation_history").is_none());
    // Each run is started under its chro run id, so a retried start never
    // starts a second run.
    assert_eq!(
        s.host.idempotency_keys(),
        vec![
            Some(run_id.to_string()),
            Some(next.execution.task_run.id.to_string())
        ]
    );
    s.host.send(
        &remote,
        json!({"event": "run.completed", "output": "Memory is fine."}),
    );
    let run = finished(&s.runtime, next.execution.task_run.id).await;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(
        assistant(&conversation(&s.runtime, run.id).await),
        Some("Memory is fine.")
    );
}

#[tokio::test]
async fn approvals_are_answered_through_the_approvals_service() {
    let s = setup(fast()).await;
    let run_id = start(&s, "Clean the build").await.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    for (prompt, command, status, choice) in [
        ("p1", "rm -rf build", ApprovalStatus::Approved, "once"),
        (
            "p2",
            "rm -rf /",
            ApprovalStatus::Denied {
                reason: Some("no".into()),
            },
            "deny",
        ),
    ] {
        s.host.send(
            &remote,
            json!({"event": "approval.request", "kind": "approval", "prompt_id": prompt,
                   "execution_generation": 1, "command": command, "description": "recursive delete",
                   "choices": ["once", "deny", "session", "always"]}),
        );
        let approval = loop {
            let pending = s.runtime.approvals().pending().await.unwrap();
            if let Some(approval) = pending.into_iter().find(|a| a.task_run_id == run_id) {
                break approval;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let request = s
            .runtime
            .approvals()
            .request(&approval.approval_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.tool_input["command"], command);
        assert_eq!(request.tool_input["description"], "recursive delete");
        s.runtime
            .approvals()
            .respond(
                &approval.approval_id,
                ApprovalResponse {
                    status,
                    answers: None,
                    responded_by: ApprovalActor::User,
                },
            )
            .await
            .unwrap();
        for _ in 0..500 {
            if s.host
                .approvals()
                .iter()
                .any(|(_, body)| body["choice"] == choice)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    // Each answer names the request it answers and the execution it belongs
    // to, as the host requires.
    assert_eq!(
        s.host.approvals(),
        vec![
            (
                remote.clone(),
                json!({"request_id": "p1", "execution_generation": 1, "choice": "once"})
            ),
            (
                remote.clone(),
                json!({"request_id": "p2", "execution_generation": 1, "choice": "deny"})
            ),
        ]
    );
    s.host.send(
        &remote,
        json!({"event": "run.completed", "output": "Cleaned."}),
    );
    assert_eq!(
        finished(&s.runtime, run_id).await.status,
        RunStatus::Completed
    );
}

#[tokio::test]
async fn stopping_a_turn_stops_the_run_on_the_host() {
    let s = setup(fast()).await;
    let run_id = start(&s, "Long job").await.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    s.host.send(
        &remote,
        json!({"event": "message.delta", "delta": "Working"}),
    );
    s.runtime.stop_run(run_id).await.unwrap().await;
    let run = finished(&s.runtime, run_id).await;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert_eq!(s.host.stops(), vec![remote]);
}

/// Waits until the turn reports itself disconnected.
async fn disconnected(runtime: &LocalRuntime, run_id: uuid::Uuid) {
    loop {
        match runtime.remote_turn_disconnected_since(run_id).await {
            Some(Some(since)) => {
                assert!(since <= chrono::Utc::now());
                return;
            }
            Some(None) => tokio::time::sleep(Duration::from_millis(10)).await,
            None => panic!("the turn ended instead of reconnecting"),
        }
    }
}

/// Long waits: only Reconnect makes the next attempt happen within a test.
fn reconnect_only() -> RemoteTurnTiming {
    RemoteTurnTiming {
        first_retry: Duration::from_secs(600),
        max_retry: Duration::from_secs(600),
        ..fast()
    }
}

#[tokio::test]
async fn a_dropped_stream_resumes_where_it_left_off() {
    let s = setup(reconnect_only()).await;
    let run_id = start(&s, "Run the checks").await.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    s.host.wait_for_stream(&remote).await;
    s.host.send(
        &remote,
        json!({"event": "message.delta", "delta": "All three "}),
    );
    let store = s.runtime.msg_stores().read().await[&run_id].clone();
    for _ in 0..500 {
        if store
            .history()
            .iter()
            .any(|e| matches!(e, LogEntry::Stdout(l) if l.contains("All three")))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    s.host.drop_stream(&remote);
    disconnected(&s.runtime, run_id).await;
    // The run goes on while nobody listens.
    s.host.send(
        &remote,
        json!({"event": "message.delta", "delta": "checks passed."}),
    );
    s.host.send(
        &remote,
        json!({"event": "run.completed", "output": "All three checks passed."}),
    );
    assert!(s.runtime.reconnect_remote_turn(run_id).await);
    let run = tokio::time::timeout(Duration::from_secs(5), finished(&s.runtime, run_id))
        .await
        .expect("Reconnect resumes without waiting for the backoff");
    assert_eq!(run.status, RunStatus::Completed);
    // The second stream picked up after the last event the first delivered.
    assert_eq!(
        s.host.resumed_from(),
        vec![(remote.clone(), None), (remote.clone(), Some("0".into()))]
    );
    assert_eq!(s.host.status_polls(), 0);
    let entries = conversation(&s.runtime, run_id).await;
    assert_eq!(assistant(&entries), Some("All three checks passed."));
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.entry_type == NormalizedEntryType::AssistantMessage)
            .count(),
        1,
        "resuming replays nothing twice: {entries:?}"
    );
    assert!(!s.runtime.reconnect_remote_turn(run_id).await);
}

#[tokio::test]
async fn once_the_host_drops_the_runs_events_its_status_is_polled() {
    let s = setup(reconnect_only()).await;
    let run_id = start(&s, "Run the checks").await.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    s.host.wait_for_stream(&remote).await;
    s.host.expire_transport(&remote);
    disconnected(&s.runtime, run_id).await;
    s.host.set_status(
        &remote,
        json!({"status": "completed", "output": "All three checks passed.", "last_event": "run.completed"}),
    );
    assert!(s.runtime.reconnect_remote_turn(run_id).await);
    let run = tokio::time::timeout(Duration::from_secs(5), finished(&s.runtime, run_id))
        .await
        .expect("Reconnect polls without waiting for the backoff");
    assert_eq!(run.status, RunStatus::Completed);
    assert!(s.host.status_polls() >= 1);
    assert_eq!(
        assistant(&conversation(&s.runtime, run_id).await),
        Some("All three checks passed.")
    );
}

#[tokio::test]
async fn a_host_unreachable_past_the_lease_fails_the_turn_visibly() {
    let s = setup(RemoteTurnTiming {
        lease: Duration::from_millis(300),
        ..fast()
    })
    .await;
    let run_id = start(&s, "Anything").await.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    s.host.drop_stream(&remote);
    s.host.go_offline();
    let run = finished(&s.runtime, run_id).await;
    assert_eq!(run.status, RunStatus::Failed);
    let entries = conversation(&s.runtime, run_id).await;
    let last = entries.last().unwrap();
    assert!(
        matches!(last.entry_type, NormalizedEntryType::ErrorMessage { .. }),
        "{last:?}"
    );
    assert!(
        last.content.contains("Cannot reconnect to ops-box"),
        "{}",
        last.content
    );
}

#[tokio::test]
async fn a_failed_run_on_the_host_fails_the_turn() {
    let s = setup(fast()).await;
    let run_id = start(&s, "Anything").await.task_run.id;
    let remote = s.host.wait_for_run(1).await;
    s.host.send(
        &remote,
        json!({"event": "run.failed", "error": "HTTP 401: invalid x-api-key"}),
    );
    let run = finished(&s.runtime, run_id).await;
    assert_eq!(run.status, RunStatus::Failed);
    let entries = conversation(&s.runtime, run_id).await;
    assert_eq!(
        entries.last().unwrap().content,
        "HTTP 401: invalid x-api-key"
    );
}

#[tokio::test]
async fn sessions_start_only_on_a_configured_host_with_its_agent() {
    let s = setup(fast()).await;
    let tasks = TaskService::new(&s.runtime);
    let mut codex = on_host(&s, "hi");
    codex.executor_profile_id = Some(ExecutorProfileId::new(BaseCodingAgent::Codex));
    assert!(matches!(
        tasks.start_execution_session(codex).await,
        Err(RuntimeError::BadRequest(m)) if m.contains("Hermes")
    ));
    let mut unknown = on_host(&s, "hi");
    unknown.execution_location = Some(ExecutionLocation::RemoteHost(RemoteHostId::from_uuid(
        uuid::Uuid::new_v4(),
    )));
    assert!(matches!(
        tasks.start_execution_session(unknown).await,
        Err(RuntimeError::BadRequest(m)) if m.contains("does not exist")
    ));
    s.runtime
        .remote_hosts()
        .update(
            s.host_id,
            UpdateRemoteHost {
                enabled: Some(false),
                ..UpdateRemoteHost::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        tasks.start_execution_session(on_host(&s, "hi")).await,
        Err(RuntimeError::BadRequest(m)) if m.contains("turned off")
    ));
    let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_runs")
        .fetch_one(s.runtime.db().pool())
        .await
        .unwrap();
    assert_eq!(runs, 0, "nothing was created for a refused start");
    assert!(s.host.runs().is_empty());
}

#[tokio::test]
async fn delegating_with_a_host_location_starts_the_child_on_the_host() {
    let s = setup(fast()).await;
    let pool = s.runtime.db().pool();
    let project =
        db::models::ProjectRecord::ensure_with_name_hint(pool, &s.repo.to_string_lossy(), None)
            .await
            .unwrap()
            .project;
    let parent = TaskRecord::new(project.id, "parent", None);
    parent.insert(pool).await.unwrap();

    let tasks = TaskService::new(&s.runtime);
    let missing = ExecutionLocation::RemoteHost(RemoteHostId::from_uuid(uuid::Uuid::new_v4()));
    assert!(tasks
        .delegate_task(parent.id, "brief".into(), None, Some(missing))
        .await
        .is_err());
    let tasks_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_records")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(tasks_before, 1, "a refused delegation creates no child");

    let child = tasks
        .delegate_task(
            parent.id,
            "Summarize the ops logs".into(),
            None,
            Some(ExecutionLocation::RemoteHost(s.host_id)),
        )
        .await
        .unwrap();
    assert_eq!(
        SessionLocation::get(pool, child.id).await.unwrap(),
        Some(ExecutionLocation::RemoteHost(s.host_id))
    );
    let edges = TaskContextRef::list_by_task_id(pool, child.id)
        .await
        .unwrap();
    assert!(edges
        .iter()
        .any(|edge| edge.kind == "delegate" && edge.target_task_id == Some(parent.id)));
    let remote = s.host.wait_for_run(1).await;
    let body = &s.host.runs()[0];
    assert!(body["input"]
        .as_str()
        .unwrap()
        .contains("Summarize the ops logs"));
    assert_eq!(body["session_id"], json!(child.id.to_string()));
    s.host.send(
        &remote,
        json!({"event": "run.completed", "output": "Logs are quiet."}),
    );
    let run = TaskRun::latest_for_task(pool, child.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        finished(&s.runtime, run.id).await.status,
        RunStatus::Completed
    );

    // The handoff and wake are unchanged: the parent gets the child's result.
    for _ in 0..500 {
        let handoffs = TaskContextRef::list_by_task_id(pool, parent.id)
            .await
            .unwrap();
        if handoffs.iter().any(|edge| edge.kind == "handoff") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the delegating session never got the handoff");
}

#[tokio::test]
async fn deliver_queues_behind_a_running_host_turn() {
    let s = setup(fast()).await;
    let started = start(&s, "First").await;
    let remote = s.host.wait_for_run(1).await;
    let outcome = TaskService::new(&s.runtime)
        .deliver(
            SendTaskMessageParams::text(started.task.id, "Second".into()),
            WhenBusy::Queue,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, local_runtime::SendOutcome::Queued { .. }));
    s.host
        .send(&remote, json!({"event": "run.completed", "output": "One."}));
    let second = s.host.wait_for_run(2).await;
    assert_eq!(
        s.host.runs()[1]["session_id"],
        json!(started.task.id.to_string())
    );
    s.host
        .send(&second, json!({"event": "run.completed", "output": "Two."}));
    let latest = TaskRun::latest_for_task(s.runtime.db().pool(), started.task.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        finished(&s.runtime, latest.id).await.status,
        RunStatus::Completed
    );
}
