//! The session-list driver against a live loopback server.

use super::*;

#[test]
fn initial_ui_state_and_projects_requests_do_not_wait_for_each_other() {
    block_on_services(async {
        use ::tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (seen, mut requests) = crate::services::rt::sync::mpsc::unbounded_channel();
        let server = ::tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let seen = seen.clone();
                ::tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                        let mut buffer = [0; 1024];
                        let count = socket.read(&mut buffer).await.unwrap();
                        if count == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buffer[..count]);
                        assert!(bytes.len() <= 64 * 1024);
                    }
                    let header = String::from_utf8(bytes).unwrap();
                    let route = header.lines().next().unwrap();
                    let initial = if route == "GET /rpc/ui-state HTTP/1.1" {
                        Some("ui-state")
                    } else if route == "GET /rpc/projects HTTP/1.1" {
                        Some("projects")
                    } else {
                        None
                    };
                    if let Some(initial) = initial {
                        let _ = seen.send(initial);
                        // Hold both responses: the other request must start
                        // without using the first response as a prerequisite.
                        std::future::pending::<()>().await;
                    } else {
                        let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    }
                });
            }
        });
        let driver = ::tokio::task::spawn_local(session_driver::drive_session_list(
            crate::services::suites::http_backend(format!("http://{address}")),
            unused_host(),
            SharedApiState::new().0,
        ));
        let observed = ::tokio::time::timeout(Duration::from_secs(5), async {
            let mut observed = std::collections::HashSet::new();
            while observed.len() < 2 {
                observed.insert(requests.recv().await.unwrap());
            }
            observed
        })
        .await;
        driver.abort();
        let _ = driver.await;
        server.abort();
        let _ = server.await;
        assert_eq!(
            observed
                .expect("Independent startup RPCs must overlap before either response completes"),
            std::collections::HashSet::from(["ui-state", "projects"])
        );
    });
}

#[test]
fn stop_during_atomic_creation_cancels_the_created_run_without_a_second_send() {
    block_on_services(async {
        use ::tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let task_id = TaskId::from_uuid(Uuid::from_u128(101));
        let run_id = RunId::from_uuid(Uuid::from_u128(102));
        let (seen_tx, seen_rx) = ::tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = ::tokio::sync::oneshot::channel();
        let server = ::tokio::spawn(async move {
            let mut release = Some(release_rx);
            let mut seen = Some(seen_tx);
            let mut paths = Vec::new();
            for index in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let header_end = loop {
                    let mut buffer = [0; 1024];
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                let path = headers.lines().next().unwrap().to_string();
                paths.push(path);
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|n| n.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while bytes.len() < header_end + length {
                    let mut buffer = [0; 1024];
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let (status, body) = match index {
                    0 => {
                        let body: serde_json::Value =
                            serde_json::from_slice(&bytes[header_end..header_end + length])
                                .unwrap();
                        assert_eq!(body["prompt"], "first turn");
                        assert!(body["task_id"].is_null());
                        seen.take().unwrap().send(()).unwrap();
                        release.take().unwrap().await.unwrap();
                        ("200 OK", serde_json::json!({"execution_id": Uuid::nil(), "task_run_id": run_id, "task_id": task_id, "project_id": Uuid::nil(), "executor_session_id": Uuid::nil()}).to_string())
                    }
                    1 => ("204 No Content", String::new()),
                    _ => ("404 Not Found", String::new()),
                };
                socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
            paths
        });
        let (api, mut feeds) = SharedApiState::new();
        let tab = Uuid::new_v4();
        let creation = crate::services::conversation_driver::create_prompt(
            crate::services::suites::http_backend(format!("http://{address}")),
            api.clone(),
            Some(tab),
            None,
            "/tmp/project".into(),
            RunPromptRequest {
                prompt: "first turn".into(),
                context_refs: vec![],
                selected_skill_ids: vec![],
                image_ids: None,
                mode: backend_protocol::TaskMessageMode::New,
                executor_profile_id: None,
                use_worktree: Some(false),
                target_branch: None,
                execution_location: None,
            },
        );
        ::tokio::time::timeout(Duration::from_secs(5), seen_rx)
            .await
            .unwrap()
            .unwrap();
        api.request_prompt_cancel(PromptCancelRequest {
            origin_tab: tab,
            task_id: None,
            run_id: None,
        });
        release_tx.send(()).unwrap();
        ::tokio::time::timeout(Duration::from_secs(5), creation)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            server.await.unwrap(),
            [
                "POST /rpc/executions/claude HTTP/1.1".to_string(),
                format!("POST /rpc/task-runs/{run_id}/cancel HTTP/1.1"),
                format!("GET /rpc/task-runs/{run_id}/with-task HTTP/1.1"),
            ]
        );
        let feed = feeds.take().unwrap();
        assert!(
            matches!(feed.prompt_dispatch_results[0].status, PromptDispatchStatus::Cancelled { task_id: Some(id), run_id: Some(run) } if id == task_id && run == run_id)
        );
        assert_eq!(api.drain_open_tasks(), [task_id]);
    });
}

#[test]
fn stop_before_the_first_prompt_queue_drains_still_creates_and_cancels_its_run() {
    assert_queued_first_prompt_survives_stop(false);
}

#[test]
fn stop_while_resolving_the_first_prompts_project_still_creates_and_cancels_its_run() {
    assert_queued_first_prompt_survives_stop(true);
}

fn assert_queued_first_prompt_survives_stop(during_project_resolution: bool) {
    block_on_services(async {
        use ::tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let task_id = TaskId::from_uuid(Uuid::from_u128(201));
        let run_id = RunId::from_uuid(Uuid::from_u128(202));
        let project_id = ProjectId::from_uuid(Uuid::from_u128(203));
        let project = serde_json::json!({
            "id": project_id, "name": "Queue regression", "git_repo_path": "/tmp/project",
            "created_at": "2026-11-24T00:00:00Z", "updated_at": "2026-11-24T00:00:00Z",
            "is_general": false
        });
        let release = std::sync::Arc::new(::tokio::sync::Notify::new());
        let server_release = release.clone();
        let (events, mut received) = crate::services::rt::sync::mpsc::unbounded_channel();
        let server = ::tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let header_end = loop {
                    let mut buffer = [0; 1024];
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                let route = headers.lines().next().unwrap();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                while bytes.len() < header_end + length {
                    let mut buffer = [0; 1024];
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let (status, body) = if route == "GET /rpc/projects HTTP/1.1" {
                    let projects = if during_project_resolution {
                        vec![]
                    } else {
                        vec![project.clone()]
                    };
                    (
                        "200 OK",
                        serde_json::json!({"projects": projects}).to_string(),
                    )
                } else if route == "POST /rpc/projects/ensure HTTP/1.1" {
                    events.send("ensure").unwrap();
                    server_release.notified().await;
                    (
                        "200 OK",
                        serde_json::json!({"project": project, "is_general": false}).to_string(),
                    )
                } else if route == "POST /rpc/executions/claude HTTP/1.1" {
                    let body: serde_json::Value =
                        serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
                    assert_eq!(body["prompt"], "keep the queued first turn");
                    assert_eq!(body["workspace_path"], "/tmp/project");
                    events.send("create").unwrap();
                    ("200 OK", serde_json::json!({"execution_id": Uuid::nil(), "task_run_id": run_id, "task_id": task_id, "project_id": project_id, "executor_session_id": Uuid::nil()}).to_string())
                } else if route == format!("POST /rpc/task-runs/{run_id}/cancel HTTP/1.1") {
                    events.send("cancel").unwrap();
                    ("204 No Content", String::new())
                } else {
                    ("404 Not Found", String::new())
                };
                socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        let (api, mut feeds) = SharedApiState::new();
        let tab = Uuid::new_v4();
        api.enqueue_prompt(QueuedPrompt {
            origin_tab: Some(tab),
            task_id: None,
            create_task_id: None,
            project_id: (!during_project_resolution).then_some(project_id),
            project_path: during_project_resolution.then(|| "/tmp/project".into()),
            title: "first turn".into(),
            prompt: "keep the queued first turn".into(),
            context_refs: vec![],
            selected_skill_ids: vec![],
            image_ids: None,
            mode: backend_protocol::TaskMessageMode::New,
            executor_profile_id: None,
            use_worktree: Some(false),
            target_branch: None,
            execution_location: None,
        });
        let stop = || {
            api.request_prompt_cancel(PromptCancelRequest {
                origin_tab: tab,
                task_id: None,
                run_id: None,
            })
        };
        if !during_project_resolution {
            stop();
        }
        let driver = ::tokio::task::spawn_local(session_driver::drive_session_list(
            crate::services::suites::http_backend(format!("http://{address}")),
            unused_host(),
            api.clone(),
        ));
        if during_project_resolution {
            assert_eq!(
                ::tokio::time::timeout(Duration::from_secs(5), received.recv())
                    .await
                    .unwrap(),
                Some("ensure")
            );
            stop();
            release.notify_one();
        }
        for expected in ["create", "cancel"] {
            assert_eq!(
                ::tokio::time::timeout(Duration::from_secs(5), received.recv())
                    .await
                    .unwrap(),
                Some(expected)
            );
        }
        ::tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let feed = feeds.take().unwrap();
                if feed.prompt_dispatch_results.iter().any(|result| {
                    result.origin_tab == tab && matches!(result.status, PromptDispatchStatus::Cancelled { task_id: Some(task), run_id: Some(run) } if task == task_id && run == run_id)
                }) {
                    break;
                }
                api.wait_for_ui_feed_change(feed.revision).await;
            }
        }).await.unwrap();
        driver.abort();
        server.abort();
    });
}

#[test]
fn stop_before_a_followup_is_dispatched_still_skips_the_send() {
    block_on_services(async {
        let (api, mut feeds) = SharedApiState::new();
        let tab = Uuid::new_v4();
        let task_id = TaskId::from_uuid(Uuid::new_v4());
        api.request_prompt_cancel(PromptCancelRequest {
            origin_tab: tab,
            task_id: None,
            run_id: None,
        });
        crate::services::conversation_driver::run_prompt(
            crate::services::suites::http_backend("http://127.0.0.1:1"),
            api.clone(),
            Some(tab),
            task_id,
            RunPromptRequest {
                execution_location: None,
                prompt: "follow-up".into(),
                context_refs: vec![],
                selected_skill_ids: vec![],
                image_ids: None,
                mode: backend_protocol::TaskMessageMode::Auto,
                executor_profile_id: None,
                use_worktree: None,
                target_branch: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            feeds.take().unwrap().prompt_dispatch_results[0].status,
            PromptDispatchStatus::Cancelled {
                task_id: Some(task_id),
                run_id: None
            }
        );
    });
}

#[test]
fn detail_free_session_failures_reach_the_localized_fallback() {
    block_on_services(async {
        use ::tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = ::tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0; 4096];
                assert!(socket.read(&mut buffer).await.unwrap() > 0);
                socket.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            }
        });
        let client = crate::services::suites::http_backend(format!("http://{address}"));
        let (api, mut feeds) = SharedApiState::new();
        for create in [false, true] {
            let request = RunPromptRequest {
                prompt: "first turn".into(),
                context_refs: vec![],
                selected_skill_ids: vec![],
                image_ids: None,
                mode: backend_protocol::TaskMessageMode::New,
                executor_profile_id: None,
                use_worktree: Some(false),
                target_branch: None,
                execution_location: None,
            };
            let tab = Some(Uuid::new_v4());
            let submission = if create {
                crate::services::conversation_driver::create_prompt(
                    client.clone(),
                    api.clone(),
                    tab,
                    None,
                    "/tmp/project".into(),
                    request,
                )
            } else {
                crate::services::conversation_driver::run_prompt(
                    client.clone(),
                    api.clone(),
                    tab,
                    TaskId::from_uuid(Uuid::new_v4()),
                    request,
                )
            };
            ::tokio::time::timeout(Duration::from_secs(5), submission)
                .await
                .unwrap()
                .unwrap();
        }
        server.await.unwrap();
        let feed = feeds.take().unwrap();
        assert_eq!(feed.prompt_dispatch_results.len(), 2);
        for result in feed.prompt_dispatch_results {
            assert_eq!(result.status, PromptDispatchStatus::Failed(String::new()));
        }
    });
}

#[test]
fn restored_database_files_request_their_own_run_project() {
    let (api, _feeds) = SharedApiState::new();
    let project = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(901));
    let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(902));
    assert_eq!(
        api.workspace_project_id(backend_protocol::WorkspaceScope::Project(project)),
        Some(project)
    );
    assert_eq!(
        api.workspace_project_id(backend_protocol::WorkspaceScope::Run(run)),
        None
    );
    assert_eq!(
        api.workspace_project_id(backend_protocol::WorkspaceScope::Run(run)),
        None
    );
    assert_eq!(api.drain_run_lookups(), vec![run]);
}

fn probe_response(name: &str, exists: bool, revision: u64) -> ui_core::host::Response {
    ui_core::host::Response {
        status: 200,
        content_type: Some("application/json".into()),
        revision: None,
        body: serde_json::to_vec(&serde_json::json!({
            "name_index": [17, revision],
            "results": [{
                "exists": exists, "kind": "file", "root": "/work",
                "absolute_path": format!("/work/docs/{name}"), "relative_path": format!("docs/{name}")
            }]
        })).unwrap(),
    }
}

#[test]
fn path_probe_waits_for_its_own_slow_index_without_another_render() {
    use super::scripted_transport::ScriptedTransport;
    use crate::services::rt::testing::TestRuntime;
    let mut runtime = TestRuntime::new();
    let transport = ScriptedTransport::new();
    let (api, mut feeds) = SharedApiState::new();
    let scope = PathProbeScope::Task(TaskId(Uuid::from_u128(83)));
    let name = "20261224_星空観測_報告資料.pptx";
    let tick = Duration::from_millis(200);
    let driver = rt::spawn(session_driver::drive_session_list(
        backend::Backend::new(transport.clone()),
        unused_host(),
        api.clone(),
    ));
    runtime.settle();
    let updates = transport.accept();
    let count = || {
        transport
            .requests
            .borrow()
            .iter()
            .filter(|r| r.path_and_query == scope.probe_path())
            .count()
    };
    transport
        .reply
        .replace(Some(probe_response(name, false, 1)));
    api.request_path_probes(scope, vec![name.into()], rt::time::now());
    runtime.advance(tick);
    assert!(transport
        .opened
        .borrow()
        .iter()
        .any(|path| path == backend_protocol::paths::PATH_INDEX_EVENTS));
    assert_eq!(
        feeds.take().unwrap().session.path_probes[&(scope, name.into())],
        Some(None)
    );
    updates.json(serde_json::json!({"17": 1, "99": 7}));
    runtime.settle();
    for _ in 0..15 {
        runtime.advance(tick);
    }
    assert_eq!(count(), 1, "no retry on time or another checkout's update");
    transport.reply.replace(Some(probe_response(name, true, 2)));
    updates.json(serde_json::json!({"17": 2, "99": 7}));
    runtime.settle();
    runtime.advance(tick);
    assert_eq!(count(), 2);
    let feed = feeds.take().unwrap();
    let hit = feed.session.path_probes[&(scope, name.into())]
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_eq!(hit.absolute_path, Some(format!("/work/docs/{name}")));
    updates.json(serde_json::json!({"17": 3}));
    runtime.settle();
    runtime.advance(tick);
    assert_eq!(count(), 2, "resolved links are left alone");
    driver.abort();
}

#[test]
fn path_probe_backlog_yields_to_the_next_message_and_bounds_http() {
    use super::scripted_transport::ScriptedTransport;
    use crate::services::rt::testing::TestRuntime;
    let mut runtime = TestRuntime::new();
    let transport = ScriptedTransport::new();
    let (api, _feeds) = SharedApiState::new();
    let task = TaskId(Uuid::from_u128(84));
    let scope = PathProbeScope::Task(task);
    let tick = Duration::from_millis(200);
    let driver = rt::spawn(session_driver::drive_session_list(
        backend::Backend::new(transport.clone()),
        unused_host(),
        api.clone(),
    ));
    runtime.settle();
    let paths = (0..2048)
        .map(|i| format!("report-{i}.html"))
        .collect::<Vec<_>>();
    api.request_path_probes(scope, paths.clone(), rt::time::now());
    let miss = serde_json::from_value(serde_json::json!({"exists":false})).unwrap();
    api.publish_path_probes(
        scope,
        paths,
        vec![miss; 2048],
        Some((17, 1)),
        rt::time::now(),
    );
    // An old row scrolled into view after the most recent reply.
    api.request_path_probes(scope, vec!["report-0.html".into()], rt::time::now());
    api.update_path_indexes([(17, 2)].into());
    let send = || {
        api.enqueue_prompt(QueuedPrompt {
            origin_tab: Some(Uuid::new_v4()),
            task_id: Some(task),
            create_task_id: None,
            project_id: None,
            project_path: None,
            title: "Next".into(),
            prompt: "Next".into(),
            context_refs: vec![],
            selected_skill_ids: vec![],
            image_ids: None,
            mode: backend_protocol::TaskMessageMode::New,
            executor_profile_id: None,
            use_worktree: None,
            target_branch: None,
            execution_location: None,
        })
    };
    let messages = || {
        transport
            .requests
            .borrow()
            .iter()
            .filter(|r| r.path_and_query == backend_protocol::paths::task_messages(task))
            .count()
    };
    let batches = || {
        transport
            .requests
            .borrow()
            .iter()
            .filter(|r| r.path_and_query == scope.probe_path())
            .map(|r| {
                serde_json::from_slice::<backend_protocol::PathProbeRequest>(&r.body)
                    .unwrap()
                    .paths
            })
            .collect::<Vec<_>>()
    };
    send();
    runtime.advance(tick);
    assert_eq!(messages(), 1, "dispatch starts on the very first tick");
    assert!(batches().is_empty());
    runtime.advance(tick);
    let first = batches();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].len(), 64);
    assert_eq!(&first[0][..2], ["report-0.html", "report-2047.html"]);
    for _ in 0..8 {
        runtime.advance(tick);
    }
    let blocked = batches();
    assert_eq!(blocked.len(), 2, "both HTTP responses are still pending");
    assert!(!blocked[1].iter().any(|path| blocked[0].contains(path)));
    send();
    runtime.advance(tick);
    assert_eq!(messages(), 2, "two blocked probes cannot delay a send");
    driver.abort();
}

#[test]
fn slow_ui_state_does_not_block_stop_or_task_subscription() {
    use super::scripted_transport::ScriptedTransport;
    use crate::services::rt::testing::TestRuntime;
    let mut runtime = TestRuntime::new();
    let transport = ScriptedTransport::new();
    let (api, _feeds) = SharedApiState::new();
    let run_id = RunId::from_uuid(Uuid::from_u128(999));
    api.request_prompt_cancel(PromptCancelRequest {
        origin_tab: Uuid::new_v4(),
        task_id: None,
        run_id: Some(run_id),
    });
    let driver = rt::spawn(session_driver::drive_session_list(
        backend::Backend::new(transport.clone()),
        unused_host(),
        api,
    ));
    runtime.advance(Duration::from_millis(200));
    assert!(
        transport
            .requests
            .borrow()
            .iter()
            .any(|request| request.path_and_query.contains(&run_id.to_string())),
        "Stop dispatch must not wait for UI-state or projects HTTP"
    );
    assert!(
        !transport.opened.borrow().is_empty(),
        "task feed starts independently"
    );
    driver.abort();
}

#[test]
fn initial_ui_state_failure_stays_unloaded_and_retries() {
    use super::scripted_transport::ScriptedTransport;
    use crate::services::rt::testing::TestRuntime;
    let mut runtime = TestRuntime::new();
    let transport = ScriptedTransport::new();
    *transport.reply.borrow_mut() = Some(ui_core::host::Response {
        status: 503,
        content_type: None,
        revision: None,
        body: Vec::new(),
    });
    let (api, mut feeds) = SharedApiState::new();
    let driver = rt::spawn(session_driver::drive_session_list(
        backend::Backend::new(transport.clone()),
        unused_host(),
        api.clone(),
    ));
    runtime.settle();
    assert!(
        feeds.take().unwrap().ui_state.is_none(),
        "failed reads cannot hydrate an empty document"
    );
    runtime.advance(Duration::from_secs(2));
    assert!(
        transport
            .requests
            .borrow()
            .iter()
            .filter(|request| request.path_and_query == "/rpc/ui-state")
            .count()
            >= 2
    );
    driver.abort();
}

fn project(id: u128, name: &str) -> backend_protocol::Project {
    let at = Utc.with_ymd_and_hms(2026, 12, 17, 0, 0, 0).unwrap();
    backend_protocol::Project {
        id: ProjectId::from_uuid(Uuid::from_u128(id)),
        slug: Some(format!("slug{id}")),
        name: name.into(),
        git_repo_path: format!("/work/{name}"),
        setup_script: None,
        dev_script: None,
        cleanup_script: None,
        copy_files: None,
        badge_color: None,
        created_at: at,
        updated_at: at,
        is_general: false,
        is_current_general: false,
    }
}

fn projects_response(projects: &[backend_protocol::Project]) -> ui_core::host::Response {
    ui_core::host::Response {
        status: 200,
        content_type: Some("application/json".into()),
        revision: None,
        body: serde_json::to_vec(&serde_json::json!({ "projects": projects })).unwrap(),
    }
}

/// A window loads the project list when it opens. A project registered
/// afterwards from elsewhere (`chro project add`, another window) joins the
/// list when the runtime announces it on the app event bus, without the
/// window reopening, so `chro desktop open project:<id>` finds it.
#[test]
fn a_project_registered_while_the_window_is_open_joins_its_list() {
    use super::scripted_transport::ScriptedTransport;
    let mut runtime = rt::testing::TestRuntime::new();
    let transport = ScriptedTransport::new();
    transport.hold.set(true);
    let app_events = transport.accept();
    let client = backend::Backend::new(transport.clone());
    let (api, _feeds) = SharedApiState::new();
    rt::spawn(app_event_driver::drive_app_events(
        client.clone(),
        api.clone(),
    ));
    runtime.settle();
    assert_eq!(transport.opened_count(), 1, "the app event bus is open");
    // The task stream is left unanswered: projects load on their own.
    rt::spawn(session_driver::drive_task_feed(client, api.clone()));
    runtime.settle();

    let names = |api: &SharedApiState| {
        api.projects()
            .iter()
            .map(|project| project.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        transport.requests.borrow().len(),
        1,
        "the list loads at launch"
    );
    transport.answer(projects_response(&[project(1, "opened")]));
    runtime.settle();
    assert_eq!(names(&api), ["opened"]);

    app_events.json(serde_json::json!({
        "type": "ui_event",
        "payload": { "kind": "projects_changed" }
    }));
    runtime.settle();
    assert_eq!(
        transport.requests.borrow().len(),
        2,
        "the announcement reloads the list"
    );
    transport.answer(projects_response(&[
        project(1, "opened"),
        project(2, "added-from-cli"),
    ]));
    runtime.settle();
    assert_eq!(names(&api), ["opened", "added-from-cli"]);
}

/// A change announced while the list is loading is not lost to the answer
/// already on its way: the list is read once more after it.
#[test]
fn a_project_change_announced_during_a_load_is_read_after_it() {
    use super::scripted_transport::ScriptedTransport;
    let mut runtime = rt::testing::TestRuntime::new();
    let transport = ScriptedTransport::new();
    transport.hold.set(true);
    let app_events = transport.accept();
    let client = backend::Backend::new(transport.clone());
    let (api, _feeds) = SharedApiState::new();
    rt::spawn(app_event_driver::drive_app_events(
        client.clone(),
        api.clone(),
    ));
    runtime.settle();
    rt::spawn(session_driver::drive_task_feed(client, api.clone()));
    runtime.settle();
    for _ in 0..3 {
        app_events.json(serde_json::json!({
            "type": "ui_event",
            "payload": { "kind": "projects_changed" }
        }));
    }
    runtime.settle();
    assert_eq!(transport.requests.borrow().len(), 1, "one load at a time");

    transport.answer(projects_response(&[project(1, "opened")]));
    runtime.settle();
    assert_eq!(
        transport.requests.borrow().len(),
        2,
        "the announcements are read by one more load"
    );
    transport.answer(projects_response(&[
        project(1, "opened"),
        project(2, "added-from-cli"),
    ]));
    runtime.settle();
    assert_eq!(api.projects().len(), 2);
    assert_eq!(transport.requests.borrow().len(), 2);
}

#[test]
fn cloud_dispatch_does_not_need_a_timer_tick() {
    use super::scripted_transport::ScriptedTransport;
    use crate::services::rt::testing::TestRuntime;

    let mut runtime = TestRuntime::new();
    let transport = ScriptedTransport::new();
    let (api, _feeds) = SharedApiState::new();
    let driver = rt::spawn(session_driver::drive_session_list(
        backend::Backend::new(transport.clone()),
        unused_host(),
        api.clone(),
    ));
    // Consume the interval's immediate first tick before opening the menu.
    runtime.settle();
    let task = TaskId::from_uuid(Uuid::from_u128(101));
    let path = format!("/rpc/cloud/sessions/{task}/agent-sign-in");
    let sent = || {
        transport
            .requests
            .borrow()
            .iter()
            .filter(|request| request.path_and_query == path)
            .count()
    };
    for revision in 1..=2 {
        api.request_cloud(CloudRequest {
            revision,
            operation: CloudOperation::Agents(task),
        });
        runtime.settle();
        assert_eq!(sent(), revision as usize);
    }
    runtime.advance(Duration::from_millis(200));
    assert_eq!(sent(), 2, "the next tick must not resend a request");
    driver.abort();
}
