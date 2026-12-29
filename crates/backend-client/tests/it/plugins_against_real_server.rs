//! Real server and native client. The CLI double emits a tool proposal but
//! cannot write the file or contact an agent service.
use backend_client::{
    plugins::*, ApprovalActor, ApprovalResponse, ApprovalStatus, CreateTaskRequest,
    SendTaskMessageRequest,
};
use serde_json::json;
use server_contract::operator::runtime_file;
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN"]
async fn signed_in_client_sees_pending_migration() {
    tokio::task::LocalSet::new().run_until(exercise()).await
}
async fn exercise() {
    let _driver = backend_api::test_support::install_tokio();
    let _environment = super::support::real_server_environment().await;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let repo = home.join("repo");
    let path = repo.join(".chro/plugins/prod-migration-guard");
    fs::create_dir_all(&path).unwrap();
    fs::write(
        path.join("chro-plugin.toml"),
        include_str!("../../../domain-rules/vectors/policy.toml").replace(">=0.1.84", ">=0.1.0"),
    )
    .unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=alice",
            "-c",
            "user.email=alice@example.org",
            "commit",
            "-m",
            "init",
        ],
    ] {
        assert!(process::std_command("git")
            .current_dir(&repo)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let cli = home.join("agent");
    fs::write(&cli,r#"#!/bin/sh
read -r request || exit 1
echo '{"type":"control_request","request_id":"1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"migrations/a.sql","content":"DROP TABLE example;"}}}'
read -r decision || exit 1
echo '{"type":"result","subtype":"success","is_error":false,"result":"done"}'
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    let mut command =
        process::tokio_command(std::env::var_os(backend_client::process::SERVER_BIN_ENV).unwrap());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("CHRO_") {
            command.env_remove(name);
        }
    }
    let mut server = command
        .args([
            "--port",
            "0",
            "--mobile-port",
            "0",
            "--no-open",
            "--db-path",
        ])
        .arg(home.join("db.sqlite"))
        .env("HOME", home)
        .env("CLAUDE_BIN", &cli)
        .env("CHRO_CONFIG_PATH", home.join("config.json"))
        .env("CHRO_ASSET_DIR", home)
        .env("CHRO_USER_DATA_DIR", home)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let runtime = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(r) = runtime_file::read(&home.join("runtime.json")) {
                break r;
            }
            assert!(server.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let client = backend_client::native_client_with_bearer(&runtime.url, runtime.owner_token);
    let project = client.ensure_project(repo.to_string_lossy()).await.unwrap();
    let plugin = client.plugins(project.id).await.unwrap().plugins.remove(0);
    assert!(!plugin.trusted);
    let revision = PluginRevision {
        project_id: project.id,
        plugin: plugin.plugin,
        sha256: plugin.sha256,
    };
    client.trust_plugin(&revision).await.unwrap();
    client
        .set_plugin_enabled(&SetPluginEnabled {
            revision,
            enabled: true,
        })
        .await
        .unwrap();
    let task = client
        .create_task(&CreateTaskRequest::titled(project.id, "test policy"))
        .await
        .unwrap();
    let mut input = SendTaskMessageRequest::auto("Review a migration");
    input.executor_profile_id = Some(json!({"executor":"CLAUDE_CODE"}));
    input.use_worktree = Some(false);
    client.send_task_message(task.id, &input).await.unwrap();
    let id = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(row) = client.list_approvals().await.unwrap().pending.pop() {
                break row.approval_id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let request = client.get_approval(&id).await.unwrap().request.unwrap();
    assert_eq!(request.rule_matches[0].rule_id, "destructive-migration");
    client
        .respond_approval(
            &id,
            &ApprovalResponse {
                status: ApprovalStatus::Denied { reason: None },
                answers: None,
                responded_by: ApprovalActor::User,
            },
        )
        .await
        .unwrap();
    server.kill().await.unwrap();
}
