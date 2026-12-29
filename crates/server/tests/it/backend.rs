//! Exercise the process boundary with null standard streams, including
//! authenticated health, CLI discovery and handover of the database lock.
use db::{
    models::{TaskRecord, TaskRun},
    types::RunStatus,
};
use serde_json::Value;
use server_contract::operator::{
    routes::HEADER_CONTRACT_REV, runtime_file::RuntimeFile, CONTRACT_REV,
};
use std::{fs, path::Path};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::support::{Server, Workspace};

async fn call(runtime: &RuntimeFile, path: &str) -> Value {
    let client = reqwest::Client::new();
    let url = format!("{}{path}", runtime.url);
    let request = if path.ends_with("/stop") || path.ends_with("/drain") {
        client.post(url)
    } else {
        client.get(url)
    };
    let value: Value = request
        .bearer_auth(&runtime.owner_token)
        .header(HEADER_CONTRACT_REV, CONTRACT_REV)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    if path == "/health" {
        value
    } else {
        value["result"].clone()
    }
}

fn cli(directory: &Path, args: &[&str]) -> Value {
    let output = process::std_command(env!("CARGO_BIN_EXE_chro-server"))
        .env_remove("CHRO_API_URL")
        .env_remove("CHRO_SESSION_TOKEN")
        .env("CHRO_RUNTIME_FILE", directory.join("runtime.json"))
        .args(["backend", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].clone()
}

#[tokio::test]
async fn idle_drain_retires_both_records_and_releases_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let (mut server, runtime) = Server::start(path, false).await;
    let sidecar = path.join("sidecar-v1.json");
    let discovery: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(discovery["schema_version"], 1);
    assert_eq!(discovery["runtime_id"], runtime.runtime_id);
    assert_eq!(discovery["base_url"], runtime.url);
    assert_eq!(discovery["pid"], runtime.pid);
    assert_eq!(discovery["token"], runtime.owner_token);
    assert_eq!(discovery["contract_rev"], runtime.contract_rev);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let health = call(&runtime, "/health").await;
    for key in ["runtime_id", "pid", "version", "started_at"] {
        assert_eq!(discovery[key], health[key]);
    }
    assert_eq!(health["running_turns"], 0);
    let status = cli(path, &["status"]);
    assert_eq!(status["runtime_id"], runtime.runtime_id);
    assert_eq!(status["status"], "running");
    assert_eq!(status["connected_clients"], 0);
    let logs = cli(path, &["logs", "--lines", "1"]);
    assert_eq!(logs["lines"].as_array().unwrap().len(), 1);
    assert_eq!(logs["log_path"], status["log_path"]);
    assert!(!fs::read_to_string(path.join("logs/server.log"))
        .unwrap()
        .contains(&runtime.owner_token));
    let mut request = format!("{}/rpc/events", runtime.url.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", runtime.owner_token).parse().unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    // The upgrade callback may run just after the handshake is received.
    for expected in [1, 0] {
        if expected == 0 {
            socket.close(None).await.unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while call(&runtime, "/v1/backend").await["connected_clients"] != expected {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    assert_eq!(cli(path, &["drain"])["running_turns"], 0);
    server.expect_clean_exit().await;
    assert!(!sidecar.exists());
    assert!(!path.join("runtime.json").exists());

    let (mut next, other) = Server::start(path, false).await;
    assert_ne!(runtime.runtime_id, other.runtime_id);
    assert_eq!(cli(path, &["restart", "--now"])["status"], "retired");
    next.expect_clean_exit().await;
}

#[tokio::test]
async fn busy_backend_exits_after_completion_or_interrupts_on_stop() {
    for stop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let Workspace {
            mut server,
            runtime,
            pool,
            project,
            ..
        } = Workspace::new(dir.path(), "turn").await;
        let task = TaskRecord::new(project.id, "test", None);
        task.insert(&pool).await.unwrap();
        let mut run = TaskRun::new_local(task.id, None);
        run.status = RunStatus::Running;
        run.insert(&pool).await.unwrap();

        for _ in 0..2 {
            let drain = call(&runtime, "/v1/backend/drain").await;
            assert_eq!(drain["running_turns"], 1);
            assert_eq!(drain["draining"], true);
        }
        assert_eq!(call(&runtime, "/health").await["draining"], true);
        assert_eq!(call(&runtime, "/v1/backend").await["status"], "draining");
        if stop {
            assert_eq!(
                call(&runtime, "/v1/backend/stop").await["interrupted_turns"],
                1
            );
        } else {
            // This external writer emits no in-process event.
            sqlx::query("UPDATE task_runs SET status = 'completed' WHERE id = ?")
                .bind(run.id)
                .execute(&pool)
                .await
                .unwrap();
        }
        server.expect_clean_exit().await;
        assert_eq!(
            TaskRun::get(&pool, run.id).await.unwrap().status,
            if stop {
                RunStatus::Cancelled
            } else {
                RunStatus::Completed
            }
        );
        assert!(!dir.path().join("sidecar-v1.json").exists());
        assert!(!dir.path().join("runtime.json").exists());
    }
}

#[tokio::test]
async fn policy_management_is_authenticated_and_bound_to_the_current_revision() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path(), "rules").await;
    let plugin = workspace
        .checkout
        .join(".chro/plugins/prod-migration-guard");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("chro-plugin.toml"),
        include_str!("../../../domain-rules/vectors/policy.toml").replace(">=0.1.84", ">=0.1.0"),
    )
    .unwrap();
    let base = format!("{}/rpc/plugins", workspace.runtime.url);
    let token = &workspace.runtime.owner_token;
    let client = reqwest::Client::new();
    let project = workspace.project.id;
    let url = format!("{base}/{project}");
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    for op in ["trust", "enabled", "settings", "secret", "try"] {
        assert_eq!(
            client
                .post(format!("{base}/{op}"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let list = || async {
        client
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<server_contract::plugins::PluginList>()
            .await
            .unwrap()
            .plugins
            .into_iter()
            .find(|p| p.plugin == "repo.prod-migration-guard")
            .unwrap()
    };
    let view = list().await;
    assert!(!view.trusted);
    let revision =
        serde_json::json!({"project_id":project,"plugin":view.plugin,"sha256":view.sha256});
    let post = |op: &str, body: Value| {
        client
            .post(format!("{base}/{op}"))
            .bearer_auth(token)
            .json(&body)
            .send()
    };
    post("trust", revision.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    post(
        "enabled",
        serde_json::json!({"revision":revision,"enabled":true}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    let dry = serde_json::json!({"project_id":project,"action":{"kind":"file_change","path":"migrations/01.sql","added":"DROP TABLE test;"}});
    let result = post("try", dry.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["decision"], "require_approval");
    assert_eq!(result["rule_matches"][0]["sha256"], view.sha256);
    fs::write(plugin.join("notes"), "changed").unwrap();
    let result = post("try", dry)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(result["decision"].is_null());
    assert!(!list().await.enabled);
    assert_eq!(post("trust", revision).await.unwrap().status(), 400);
}
