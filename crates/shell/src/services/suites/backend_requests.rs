//! Request fixture comparison: every backend call the drivers make is sent
//! once through the native client and once through the services backend over
//! the desktop transport, against the same capturing server. Method, path and
//! query, content type, authorization and body must match byte for byte (up
//! to the multipart boundary), and so must the error each side reports for
//! the same success, conflict and not-found replies.

use std::future::Future;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use ::tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use backend_protocol::{
    BaseCodingAgent, DiffQuery, ExecutionLocation, ForkWorkspace, GitScope, MediaQuery,
    MergeTaskRunRequest, PathProbeScope, ProjectEntriesQuery, ProjectId, RunId, TaskId, TaskStatus,
    UpdateEditorConfigRequest, WorkspaceScope,
};
use serde_json::json;
use uuid::Uuid;

use super::block_on_services;
use crate::services::backend::Backend;
use backend_client::transport::HttpTransport;

const BEARER: &str = "fixture-bearer";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Captured {
    method: String,
    target: String,
    content_type: Option<String>,
    authorization: Option<String>,
    body: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Reply {
    status: u16,
    body: &'static str,
}

const REPLIES: [Reply; 3] = [
    Reply {
        status: 200,
        body: "{}",
    },
    Reply {
        status: 409,
        body: r#"{"error":{"message":"revision conflict"}}"#,
    },
    Reply {
        status: 404,
        body: "",
    },
];

/// Serve `reply` to every request and record what arrived.
async fn capture_server(reply: Reply) -> (String, Arc<Mutex<Vec<Captured>>>) {
    let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = captured.clone();
    ::tokio::spawn(async move {
        loop {
            let Ok((mut connection, _)) = listener.accept().await else {
                return;
            };
            let sink = sink.clone();
            ::tokio::spawn(async move {
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 8192];
                let (head, body_start, length) = loop {
                    let count = connection.read(&mut buffer).await.unwrap_or(0);
                    if count == 0 {
                        return;
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&bytes[..end]).into_owned();
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        break (head, end + 4, length);
                    }
                };
                while bytes.len() < body_start + length {
                    let count = connection.read(&mut buffer).await.unwrap_or(0);
                    if count == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let mut lines = head.lines();
                let mut request_line = lines.next().unwrap_or_default().split(' ');
                let header = |name: &str| {
                    head.lines().skip(1).find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case(name)
                            .then(|| value.trim().to_owned())
                    })
                };
                sink.lock().unwrap().push(Captured {
                    method: request_line.next().unwrap_or_default().to_owned(),
                    target: request_line.next().unwrap_or_default().to_owned(),
                    content_type: header("content-type"),
                    authorization: header("authorization"),
                    body: bytes[body_start..(body_start + length).min(bytes.len())].to_vec(),
                });
                let reason = http::StatusCode::from_u16(reply.status)
                    .ok()
                    .and_then(|status| status.canonical_reason())
                    .unwrap_or("");
                let response = format!(
                    "HTTP/1.1 {} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.status,
                    reply.body.len(),
                    reply.body
                );
                let _ = connection.write_all(response.as_bytes()).await;
            });
        }
    });
    (base, captured)
}

/// Replace a multipart boundary with a fixed token in header and body.
fn normalize(mut captured: Captured) -> Captured {
    let boundary = captured
        .content_type
        .as_deref()
        .and_then(|value| value.split_once("boundary="))
        .map(|(_, boundary)| boundary.to_owned());
    if let Some(boundary) = boundary {
        captured.content_type = captured
            .content_type
            .map(|value| value.replace(&boundary, "BOUNDARY"));
        captured.body = String::from_utf8_lossy(&captured.body)
            .replace(&boundary, "BOUNDARY")
            .into_bytes();
    }
    captured
}

fn outcome<T>(result: anyhow::Result<T>, base: &str) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(error) => error.to_string().replace(base, ""),
    }
}

fn native(base: &str) -> backend_client::BackendClient {
    backend_client::native_client_with_bearer(base.to_owned(), BEARER)
}

fn portable(base: &str) -> Backend {
    let authorization = format!("Bearer {BEARER}");
    Backend::new(Rc::new(HttpTransport::with_endpoints(
        base.to_owned(),
        Some(&authorization),
        "",
    )))
}

/// Run `call` against a fresh capture server answering `reply`.
async fn exchange<F, Fut>(reply: Reply, call: F) -> (Vec<Captured>, String)
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = String>,
{
    let (base, captured) = capture_server(reply).await;
    let outcome = call(base).await;
    let captured = captured.lock().unwrap().drain(..).map(normalize).collect();
    (captured, outcome)
}

async fn compare<N, NFut, P, PFut>(label: &str, native_call: N, portable_call: P)
where
    N: Fn(String) -> NFut,
    NFut: Future<Output = String>,
    P: Fn(String) -> PFut,
    PFut: Future<Output = String>,
{
    for reply in REPLIES {
        let (native_requests, native_outcome) = exchange(reply, &native_call).await;
        let (portable_requests, portable_outcome) = exchange(reply, &portable_call).await;
        assert!(
            native_requests.len() <= 1,
            "{label}: native sent {native_requests:?}"
        );
        assert_eq!(
            portable_requests, native_requests,
            "{label}: request differs for a {} reply",
            reply.status
        );
        assert_eq!(
            portable_outcome, native_outcome,
            "{label}: outcome differs for a {} reply",
            reply.status
        );
    }
}

/// Compare one call expression on both clients; `$c` names the client.
macro_rules! same_wire {
    (|$c:ident| $call:expr) => {
        compare(
            stringify!($call),
            |base: String| async move {
                let $c = native(&base);
                outcome($call.await, &base)
            },
            |base: String| async move {
                let $c = portable(&base);
                outcome($call.await, &base)
            },
        )
        .await
    };
}

fn sample<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).expect("fixture value")
}

fn project() -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(1))
}

fn run() -> RunId {
    RunId::from_uuid(Uuid::from_u128(2))
}

fn task() -> TaskId {
    TaskId::from_uuid(Uuid::from_u128(3))
}

fn item() -> Uuid {
    Uuid::from_u128(4)
}

fn write_request() -> backend_protocol::WriteProjectFileRequest {
    sample(json!({"relative_path": "notes/a b.md", "content": "x", "expected_revision": "r1"}))
}

fn message() -> backend_protocol::SendTaskMessageRequest {
    sample(json!({
        "prompt": "continue",
        "executor_profile_id": null,
        "image_ids": [Uuid::from_u128(9)],
        "use_worktree": true,
        "target_branch": "main",
        "selected_skill_ids": ["skill"],
    }))
}

fn image(mime: Option<&str>) -> backend_protocol::ImageUploadMultipart {
    backend_protocol::ImageUploadMultipart {
        file_name: "shot \"1\".png".into(),
        mime_type: mime.map(str::to_owned),
        bytes: vec![1, 2, 3],
    }
}

#[test]
fn settings_and_catalog_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_wire!(|c| c.executor_profile());
        same_wire!(|c| c.executor_install_status());
        same_wire!(
            |c| c.update_executor_profile(&sample(json!({"executor": "CODEX", "variant": null})))
        );
        same_wire!(|c| c.agent_models(true));
        same_wire!(|c| c.agent_models(false));
        same_wire!(|c| c.antigravity_models());
        same_wire!(|c| c.pi_models());
        same_wire!(|c| c.pi_credentials());
        same_wire!(|c| c.set_pi_api_key("openai", "sk-test"));
        same_wire!(|c| c.delete_pi_credential("open ai"));
        same_wire!(|c| c.mcp_config(Some(BaseCodingAgent::Codex)));
        same_wire!(|c| c.mcp_config(None));
        same_wire!(|c| c.save_mcp_config(&sample(
            json!({"servers": {"a": {"command": "x"}}, "executor": "CLAUDE_CODE"})
        )));
        same_wire!(|c| c.mcp_status(Some(BaseCodingAgent::ClaudeCode)));
        same_wire!(|c| c.cli_status());
        same_wire!(|c| c.editor_config());
        same_wire!(|c| c.appearance_config());
        same_wire!(|c| c.update_appearance_config(&sample(json!({"theme": "dark"}))));
        same_wire!(|c| c.preferences());
        same_wire!(|c| c.update_preferences(&sample(
            json!({"language": "ja", "show_hidden_entries": true})
        )));
        same_wire!(|c| c.update_editor_config(&UpdateEditorConfigRequest::default()));
        same_wire!(|c| c.notification_config());
        same_wire!(|c| c.update_notification_config(&sample(json!({"enabled": true}))));
        same_wire!(|c| c.merge_settings());
        same_wire!(|c| c.update_merge_settings(&sample(json!({"merge_commit_template": "t"}))));
        same_wire!(|c| c.worktree_info());
        same_wire!(|c| c.worktree_sizes());
        same_wire!(|c| c.cleanup_worktrees(Some(vec!["/tmp/a b".into()])));
        same_wire!(|c| c.cleanup_worktrees(None));
        same_wire!(|c| c.flag_registry());
        same_wire!(|c| c.list_skills(Some("/tmp/work space".into())));
        same_wire!(|c| c.list_skills(None));
        same_wire!(|c| c.agent_launch_settings());
        same_wire!(|c| c
            .update_agent_launch_settings(&sample(json!({"executor": "CODEX", "args": "--x"}))));
        same_wire!(|c| c.mobile_interfaces());
        same_wire!(|c| c.mobile_address_preference());
        same_wire!(|c| c.update_mobile_address_preference(&Default::default()));
        same_wire!(|c| c.mobile_devices());
        same_wire!(|c| c.mobile_pairing_offer(&Default::default()));
        same_wire!(|c| c.revoke_mobile_device(item()));
    });
}

#[test]
fn project_and_workspace_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        let entries = ProjectEntriesQuery {
            relative_path: Some("src dir".into()),
            recursive: true,
            detail: Some("full".into()),
        };
        let entries = &entries;
        same_wire!(|c| c.list_projects());
        same_wire!(|c| c.set_project_badge_color(project(), Some("#ff0000".into())));
        same_wire!(|c| c.set_project_badge_color(project(), None));
        same_wire!(|c| c.ensure_general_project());
        same_wire!(|c| c.ensure_project("/tmp/repo dir"));
        same_wire!(|c| c.project_tree(project()));
        same_wire!(|c| c.list_attached_workspace_entries("/tmp/a b", true));
        same_wire!(|c| c.read_attached_workspace_file("/tmp/root", "dir/é #?&.md"));
        same_wire!(|c| c.write_attached_workspace_file("/tmp/root", &write_request()));
        same_wire!(|c| c.list_workspace_entries(WorkspaceScope::Project(project()), entries));
        same_wire!(|c| c.list_workspace_entries(WorkspaceScope::Run(run()), entries));
        same_wire!(|c| c.probe_workspace_paths(
            PathProbeScope::Task(task()),
            vec!["src/lib.rs:8".into(), "a b".into()]
        ));
        same_wire!(|c| c.probe_workspace_paths(PathProbeScope::Project(project()), Vec::new()));
        same_wire!(|c| c.read_workspace_file(WorkspaceScope::Project(project()), "a b.md"));
        same_wire!(|c| c.read_workspace_file(WorkspaceScope::Run(run()), "a+b.md"));
        same_wire!(|c| c.resolve_workspace_file(WorkspaceScope::Run(run()), "Note & co"));
        same_wire!(|c| c.resolve_workspace_file(WorkspaceScope::Project(project()), "n"));
        same_wire!(|c| c.write_workspace_file(WorkspaceScope::Run(run()), &write_request()));
        same_wire!(|c| c.write_workspace_file(WorkspaceScope::Project(project()), &write_request()));
        same_wire!(|c| c.write_project_file(project(), &write_request()));
        same_wire!(|c| c.upload_project_binary_file(
            project(),
            &backend_protocol::WriteBinaryFileMultipart {
                relative_path: "img/a \"b\".png".into(),
                file: vec![1, 2, 3],
            }
        ));
        same_wire!(|c| c.upload_project_binary_file(
            project(),
            &backend_protocol::WriteBinaryFileMultipart {
                relative_path: "dir/".into(),
                file: Vec::new(),
            }
        ));
        same_wire!(|c| c.delete_project_file(project(), "a b.md"));
        same_wire!(
            |c| c.create_project_directory(project(), &sample(json!({"relative_path": "new dir"})))
        );
        same_wire!(|c| c.query_cbase(
            project(),
            &sample(
                json!({"content": "version: 1", "basePath": "t.cbase", "offset": 0, "limit": 50})
            )
        ));
        same_wire!(|c| c.persist_cbase(
            project(),
            &sample(json!({
                "basePath": "t.cbase",
                "definition": {
                    "version": 1,
                    "name": "Tasks",
                    "dataset": {"include": ["tasks/**/*.md"]},
                    "properties": {},
                    "views": []
                },
                "properties": {},
                "viewId": "open"
            }))
        ));
        same_wire!(|c| c.set_cbase_property(
            project(),
            &sample(json!({"filePath": "a.md", "key": "done", "value": true}))
        ));
        same_wire!(|c| c.rename_project_entry(
            project(),
            &sample(json!({"old_relative_path": "a", "new_relative_path": "b c"}))
        ));
        same_wire!(|c| c.copy_project_entry(
            project(),
            &sample(json!({"source_relative_path": "a", "dest_relative_path": "b"}))
        ));
        same_wire!(|c| c.list_workspace_media(WorkspaceScope::Run(run()), &MediaQuery::default()));
        same_wire!(|c| c.list_workspace_media(
            WorkspaceScope::Project(project()),
            &sample(json!({"limit": 10}))
        ));
        same_wire!(
            |c| c.read_workspace_binary(WorkspaceScope::Project(project()), "clips/a b#1?.mp4")
        );
        same_wire!(|c| c.read_workspace_binary(WorkspaceScope::Run(run()), "x.png"));
        same_wire!(|c| c.reveal_workspace_file(WorkspaceScope::Run(run()), "a.md"));
        same_wire!(|c| c.reveal_workspace_file(WorkspaceScope::Project(project()), "a.md"));
        same_wire!(|c| c.resolve_run_absolute_path(run(), "a b.md"));
        same_wire!(|c| c.search_project(
            project(),
            &sample(json!({"q": "needle & hay", "limit": 20, "files_only": true, "mode": "fuzzy"}))
        ));
        same_wire!(|c| c.list_project_git_branches(project()));
        same_wire!(|c| c.init_project_git(project()));
        same_wire!(|c| c.upload_image(&image(Some("image/png"))));
        same_wire!(|c| c.upload_image(&image(None)));
        same_wire!(|c| c.upload_image(&image(Some("not a mime"))));
        same_wire!(|c| c.image_metadata("/tmp/a b.png"));
        same_wire!(|c| c.upload_task_image(task(), &image(Some("image/jpeg"))));
        same_wire!(|c| c.upload_run_image(run(), &image(Some("image/webp"))));
        same_wire!(|c| c.delete_image(item()));
        same_wire!(|c| c.read_ui_state(None));
        same_wire!(|c| c.read_ui_state(Some("sha256:known")));
        same_wire!(|c| c.write_ui_state(&sample(json!({"draft": "x", "removed": null}))));
    });
}

#[test]
fn git_and_run_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        for scope in [GitScope::Run(run()), GitScope::Project(project())] {
            same_wire!(|c| c.git_status(scope));
            same_wire!(|c| c.git_decorated_tree(scope));
            same_wire!(|c| c.git_branches(scope));
            same_wire!(|c| c.git_stage(scope, vec!["a b".into()]));
            same_wire!(|c| c.git_unstage(scope, vec!["a".into()]));
            same_wire!(|c| c.git_commit(scope, "message"));
            same_wire!(|c| c.git_generate_commit_message(scope));
            same_wire!(|c| c.git_diff(scope, &DiffQuery::default()));
            same_wire!(|c| c.git_push(scope));
            same_wire!(|c| c.git_pull(scope));
            same_wire!(|c| c.git_discard_all(scope));
            same_wire!(|c| c.git_discard_files(scope, vec!["a".into()]));
        }
        same_wire!(|c| {
            c.update_task_run_git(
            run(),
            &sample(json!({"branch": "b", "target_branch": null, "container_ref": null, "workspace_path": null}))
        )
        });
        same_wire!(|c| c.merge_run(run(), &MergeTaskRunRequest::default()));
        same_wire!(|c| c.rebase_run(
            run(),
            &sample(json!({"new_base_branch": "main", "old_base_branch": null}))
        ));
        same_wire!(|c| c.run_branch_status(run()));
        same_wire!(|c| c.abort_run_conflicts(run()));
    });
}

#[test]
fn session_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_wire!(|c| c.start_execution_session(&sample(json!({
            "prompt": "p",
            "workspace_path": "/tmp/w",
            "resume_session_id": null,
            "force_new_attempt": null,
            "task_id": null,
            "executor_profile_id": null,
            "image_ids": null,
            "use_worktree": true,
            "target_branch": "main"
        }))));
        same_wire!(|c| c.start_execution_session(&sample(json!({
            "prompt": "p",
            "workspace_path": "/tmp/w",
            "resume_session_id": null,
            "force_new_attempt": null,
            "task_id": null,
            "create_task_id": "00000000-0000-0000-0000-000000000042",
            "executor_profile_id": null,
            "image_ids": null,
            "use_worktree": true,
            "target_branch": "main"
        }))));
        same_wire!(|c| c.send_task_message(task(), &message()));
        same_wire!(|c| c.task_last_message(task()));
        same_wire!(|c| c.task_exchange_turns(task()));
        same_wire!(|c| c.task_session_exchange(task(), item()));
        same_wire!(|c| c.task_context_refs(task()));
        same_wire!(|c| c.task_referenced_by(task()));
        same_wire!(|c| c.task_pending_question(task()));
        same_wire!(|c| c.respond_approval(
            "approval 1",
            &sample(json!({"status": {"status": "approved"}}))
        ));
        same_wire!(|c| c.fork_task_latest(task(), Some(ForkWorkspace::NewWorktree)));
        same_wire!(|c| c.fork_task_latest(task(), None));
        same_wire!(|c| c.fork_task_run(run(), Some(ForkWorkspace::Same)));
        same_wire!(|c| c.get_task_run_with_task(run()));
        same_wire!(|c| c.update_task_status(task(), TaskStatus::Cancelled));
        same_wire!(|c| c.update_task_title(task(), "Title"));
        same_wire!(|c| c.cancel_task(task()));
        same_wire!(|c| c.withdraw_queued_message(task(), item()));
        same_wire!(|c| c.queue_task_message(task(), &message()));
        same_wire!(|c| c.edit_queued_message(task(), item(), "edited \"text\""));
        same_wire!(|c| c.reorder_session_queue(task(), &[item(), Uuid::from_u128(5)]));
        same_wire!(|c| c.send_queued_message_now(task(), item()));
        same_wire!(|c| c.cancel_task_run(run()));
        same_wire!(|c| c.set_task_icon(task(), Some("rocket")));
        same_wire!(|c| c.set_task_icon(task(), None));
    });
}

#[test]
fn archive_and_session_list_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_wire!(|c| c.archived_worktrees());
        same_wire!(|c| c.update_archived_worktree_limit(
            &server_contract::UpdateArchivedWorktreeLimitRequest { limit_gb: 40 }
        ));
        same_wire!(|c| c.update_merge_auto_archive(
            &server_contract::UpdateMergeAutoArchiveRequest { enabled: true }
        ));
        same_wire!(|c| c.session_list(&server_contract::SessionListQuery {
            project_id: Some(project()),
            project_ids: None,
            archived: true,
            q: Some("fix \"login\" & retry".into()),
            ids: None,
            sort: "updated".into(),
            offset: 50,
            limit: 25,
        }));
        same_wire!(|c| c.task_delete_plan(task()));
        same_wire!(|c| c.delete_task(task()));
        same_wire!(|c| c.list_task_runs(task()));
        same_wire!(|c| c.get_project(project()));
    });
}

#[test]
fn automation_requests_match_the_native_client() {
    fn automation() -> server_contract::AutomationId {
        server_contract::AutomationId::from_uuid(Uuid::from_u128(6))
    }
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_wire!(|c| c.automations());
        same_wire!(|c| c.automation(automation()));
        same_wire!(|c| c.create_automation(&sample(json!({
            "project_id": project(),
            "prompt": "Summarize yesterday's runs",
            "schedule": {"kind": "daily", "time": "09:00"},
            "timezone": "Asia/Tokyo",
            "name": "Morning summary",
            "executor_profile": null,
            "precheck_command": null
        }))));
        same_wire!(|c| c.update_automation(
            automation(),
            &server_contract::UpdateAutomationRequest {
                name: Some("Renamed".into()),
                executor_profile: Some(None),
                ..Default::default()
            }
        ));
        same_wire!(|c| c.delete_automation(automation()));
        same_wire!(|c| c.run_automation(automation()));
        same_wire!(|c| c.mark_automation_read(automation()));
    });
}

#[test]
fn cloud_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_wire!(|c| c.cloud_status());
        same_wire!(|c| c.cloud_status_for_action());
        same_wire!(|c| c.cloud_login());
        same_wire!(|c| c.cloud_logout());
        same_wire!(|c| c.cloud_cancel());
        same_wire!(|c| c.cloud_session(task()));
        same_wire!(|c| c.cloud_waiting_result(task()));
        same_wire!(|c| c.resolve_cloud_result(
            task(),
            run(),
            backend_protocol::CloudResultChoice::Replace
        ));
        same_wire!(|c| c.move_cloud_session(task(), ExecutionLocation::default()));
        same_wire!(|c| c.cloud_screen(task()));
        same_wire!(|c| c.cloud_agent_sign_in_status(task()));
        same_wire!(|c| c.cloud_agent_sign_in_start(task(), "codex"));
        same_wire!(|c| c.cloud_agent_sign_in_code(task(), "codex", "12 34"));
        same_wire!(|c| c.cloud_agent_sign_in_cancel(task(), "codex"));
    });
}

#[test]
fn remote_host_requests_match_the_native_client() {
    let host = || backend_protocol::RemoteHostId::from_uuid(Uuid::from_u128(9));
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_wire!(|c| c.remote_hosts());
        same_wire!(|c| c.add_remote_host(&backend_protocol::AddRemoteHost {
            name: "build-01".into(),
            base_url: "http://100.64.0.2:8642".into(),
            key: "fixture-key".into(),
        }));
        same_wire!(|c| c.update_remote_host(
            host(),
            &backend_protocol::UpdateRemoteHost {
                enabled: Some(false),
                ..Default::default()
            }
        ));
        same_wire!(|c| c.remove_remote_host(host()));
        same_wire!(|c| c.check_remote_host(host()));
        same_wire!(|c| c.remote_host_details());
        same_wire!(|c| c.ssh_host_candidates());
        same_wire!(
            |c| c.register_remote_host(&backend_protocol::AddRemoteHostRequest {
                host: backend_protocol::AddRemoteHost {
                    name: "spark".into(),
                    base_url: "spark".into(),
                    key: String::new(),
                },
                protocol: backend_protocol::RemoteHostProtocol::Ssh,
                ssh: backend_protocol::SshOptions {
                    agent: backend_protocol::SshAgent::Claude,
                    remote_dir: Some("~/work".into()),
                    identity_file: None,
                },
            })
        );
        same_wire!(|c| c.configure_remote_host(
            host(),
            &backend_protocol::UpdateRemoteHostRequest {
                agent: Some(backend_protocol::SshAgent::Codex),
                remote_dir: Some(String::new()),
                ..Default::default()
            }
        ));
        same_wire!(|c| c.probe_remote_host(host()));
        same_wire!(|c| c.remote_turn_connection(run()));
        same_wire!(|c| c.reconnect_remote_turn(run()));
    });
}

/// The first WebSocket upgrade request a subscription sends.
async fn first_upgrade<F: FnOnce(String) -> R, R>(subscribe: F) -> Captured {
    let (base, captured) = capture_server(Reply {
        status: 404,
        body: "",
    })
    .await;
    let subscription = subscribe(base);
    let deadline = ::tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(request) = captured.lock().unwrap().first().cloned() {
            drop(subscription);
            return request;
        }
        assert!(
            ::tokio::time::Instant::now() < deadline,
            "no upgrade request arrived"
        );
        ::tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

macro_rules! same_feed {
    (|$c:ident| $subscribe:expr) => {{
        let native_request = first_upgrade(|base| {
            let $c = native(&base);
            $subscribe
        })
        .await;
        let portable_request = first_upgrade(|base| {
            let $c = portable(&base);
            $subscribe
        })
        .await;
        assert_eq!(native_request.method, "GET", "{}", stringify!($subscribe));
        assert_eq!(
            (&portable_request.target, &portable_request.authorization),
            (&native_request.target, &native_request.authorization),
            "{}",
            stringify!($subscribe)
        );
    }};
}

#[test]
fn feed_upgrade_requests_match_the_native_client() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        same_feed!(|c| c.subscribe_tasks(None));
        same_feed!(|c| c.subscribe_tasks(Some(project())));
        same_feed!(|c| c.subscribe_task_drafts(project()));
        same_feed!(|c| c.subscribe_task_runs(task()));
        same_feed!(|c| c.subscribe_task_sessions(task()));
        same_feed!(|c| c.subscribe_session_queue(task()));
        same_feed!(|c| c.subscribe_run_logs(run()));
        same_feed!(|c| c.subscribe_run_diff(run(), Some(true)));
        same_feed!(|c| c.subscribe_run_diff_scoped(
            run(),
            None,
            Some(server_contract::DiffScope::Session)
        ));
        same_feed!(|c| c.subscribe_repo_events(GitScope::Run(run())));
        same_feed!(|c| c.subscribe_repo_events(GitScope::Project(project())));
        same_feed!(|c| c.subscribe_app_events());
        same_feed!(|c| c.subscribe_project_tree(project()));
        same_feed!(|c| c.subscribe_attached_workspace_files("/tmp/a b&c"));
    });
}

#[test]
fn live_ui_state_revision_contract_is_explicit() {
    block_on_services(async {
        let _shared_runtime = backend_api::test_support::install_tokio();
        let (base, captured) = capture_server(Reply {
            status: 200,
            body: r#"{"database":"db","revision":"r2","previous_revision":"r1"}"#,
        })
        .await;
        let result = portable(&base).write_ui_state(&Default::default()).await;
        assert!(result.is_ok(), "{result:?}");
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "PUT");
        assert_eq!(requests[0].target, "/rpc/ui-state?response=revision");
        assert_eq!(
            requests[0].authorization.as_deref(),
            Some("Bearer fixture-bearer")
        );
        assert_eq!(
            requests[0].content_type.as_deref(),
            Some("application/json")
        );
    });
}
