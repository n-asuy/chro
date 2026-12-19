//! Session and branch scopes through the real WebSocket/server/git boundary.
use futures::StreamExt;
use std::{collections::BTreeSet, path::Path, time::Duration};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
struct Server(std::process::Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn git(root: &Path, args: &[&str]) -> String {
    let result = process::std_command("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8_lossy(&result.stdout).trim().into()
}
async fn snapshot(url: &str, token: &str) -> (BTreeSet<String>, Vec<serde_json::Value>) {
    let mut request = url.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let mut keys = BTreeSet::new();
    let mut entries = Vec::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let tokio_tungstenite::tungstenite::Message::Text(text) = message {
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            let patch = value
                .get("payload")
                .and_then(|v| v.as_array())
                .expect("JSON patch frame");
            if patch.is_empty() {
                break;
            }
            for op in patch {
                if let Some(path) = op["path"].as_str().and_then(|p| p.strip_prefix("/diffs/")) {
                    keys.insert(path.replace("~1", "/").replace("~0", "~"));
                    entries.push(op["value"].clone());
                }
            }
        }
    }
    let _ = socket.close(None).await;
    (keys, entries)
}
#[tokio::test]
async fn session_scope_uses_first_run_and_includes_current_worktree() {
    let directory = tempfile::tempdir().unwrap();
    let checkout = directory.path().join("checkout");
    let worktree = directory.path().join("worktree");
    std::fs::create_dir(&checkout).unwrap();
    git(&checkout, &["init", "--initial-branch=main"]);
    git(&checkout, &["config", "user.email", "test@example.com"]);
    git(&checkout, &["config", "user.name", "Test"]);
    std::fs::write(checkout.join("base.txt"), "base\n").unwrap();
    git(&checkout, &["add", "."]);
    git(&checkout, &["commit", "-m", "base"]);
    git(
        &checkout,
        &[
            "worktree",
            "add",
            "-b",
            "session",
            worktree.to_str().unwrap(),
        ],
    );
    std::fs::write(worktree.join("earlier.txt"), "another session\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-m", "before first run"]);
    let before = git(&worktree, &["rev-parse", "HEAD"]);
    std::fs::write(worktree.join("base.txt"), "session committed\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-m", "this session"]);
    std::fs::write(worktree.join("base.txt"), "session uncommitted\n").unwrap();
    std::fs::write(worktree.join("untracked.txt"), "new\n").unwrap();
    let db_path = directory.path().join("db.sqlite");
    let mut command = process::std_command(env!("CARGO_BIN_EXE_chro-server"));
    // Nothing of an enclosing chro session (dev-events directory, runtime
    // file, session token) may reach the server under test.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("CHRO_") {
            command.env_remove(name);
        }
    }
    let mut server = Server(
        command
            .args(["--port", "0", "--no-open", "--db-path"])
            .arg(&db_path)
            .env("CHRO_CONFIG_PATH", directory.path().join("config.json"))
            .env("CHRO_ASSET_DIR", directory.path())
            .env("CHRO_USER_DATA_DIR", directory.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let runtime = loop {
        if let Ok(runtime) =
            server_contract::operator::runtime_file::read(&directory.path().join("runtime.json"))
        {
            break runtime;
        }
        assert!(server.0.try_wait().unwrap().is_none());
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    let project = db::models::ProjectRecord::ensure_with_name_hint(
        &pool,
        &checkout.to_string_lossy(),
        Some("Diff fixture"),
    )
    .await
    .unwrap()
    .project;
    let mut task = db::models::TaskRecord::new(project.id, "Diff fixture", None);
    task.branch = Some("session".into());
    task.worktree_path = Some(worktree.to_string_lossy().into());
    task.insert(&pool).await.unwrap();
    let mut run = db::models::TaskRun::new_local(task.id, None);
    run.before_head_commit = Some(before.clone());
    run.created_at = chrono::Utc::now() - chrono::Duration::minutes(10);
    run.branch_name = Some("session".into());
    run.target_branch = Some("main".into());
    run.workspace_path = Some(worktree.to_string_lossy().into_owned());
    run.container_ref = run.workspace_path.clone();
    run.status = db::types::RunStatus::Completed;
    run.insert(&pool).await.unwrap();
    let mut later = run.clone();
    later.id = uuid::Uuid::new_v4();
    later.slug = None;
    later.created_at = chrono::Utc::now();
    later.before_head_commit = Some(git(&worktree, &["rev-parse", "HEAD"]));
    later.insert(&pool).await.unwrap();
    let base = format!(
        "{}/rpc/task-runs/{}/diff",
        runtime.url.replace("http://", "ws://"),
        later.id
    );
    let (session, entries) = snapshot(&format!("{base}?scope=session"), &runtime.owner_token).await;
    assert_eq!(
        session,
        BTreeSet::from(["base.txt".into(), "untracked.txt".into()])
    );
    assert!(entries.iter().any(|v| v["content"]["new_content"]
        .as_str()
        .is_some_and(|s| s.contains("uncommitted"))));
    let (branch, _) = snapshot(&format!("{base}?scope=branch"), &runtime.owner_token).await;
    assert!(branch.contains("earlier.txt"));
    assert!(branch.len() > session.len());
    let (legacy, _) = snapshot(&base, &runtime.owner_token).await;
    assert_eq!(legacy, branch);
    let (stats, entries) = snapshot(
        &format!("{base}?scope=session&stats_only=true"),
        &runtime.owner_token,
    )
    .await;
    assert_eq!(stats, session);
    assert!(entries
        .iter()
        .all(|v| v["content"]["new_content"].is_null()));
    let mut request = format!("{base}?scope=unknown")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", runtime.owner_token).parse().unwrap(),
    );
    let result = tokio_tungstenite::connect_async(request).await;
    assert!(
        matches!(result,Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status()==400)
    );
}
