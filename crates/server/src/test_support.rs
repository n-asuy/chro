//! A real server state on a throwaway database, for tests that go through
//! the router.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use db::models::{ProjectRecord, TaskRecord};
use local_runtime::LocalRuntime;
use local_runtime::RuntimeOptions;
use tempfile::TempDir;
use uuid::Uuid;

use crate::{operator, runtime_identity::RuntimeIdentity, AppState};

pub(crate) struct TestApp {
    pub state: AppState,
    pub dir: TempDir,
}

/// Point the runtime's config and per-user directories (the image cache
/// lives under the home directory) at a directory of their own, once per test
/// process, so tests never read or write the user's settings, caches or
/// sessions. Returns that directory.
fn isolate_config() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        // Cloud route tests must never consult the host's credential store.
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        let home = tempfile::tempdir().expect("test home").keep();
        // An inherited desktop profile must never override this fixture.
        std::env::set_var("CHRO_GPUI_DATA_DIR", &home);
        std::env::set_var("CHRO_CONFIG_PATH", home.join("config.json"));
        std::env::set_var("HOME", &home);
        // Cloud settings and session worktrees live outside the home
        // directory unless these say otherwise.
        std::env::set_var("CHRO_CONFIG_DIR", &home);
        std::env::set_var("CHRO_WORKTREE_DIR", home.join("worktrees"));
        for cloud_setting in [
            "CHRO_CLOUD_CONTROL_PLANE_URL",
            "CHRO_CLOUD_ACCESS_AUDIENCE",
            "CHRO_CLOUD_TRANSFER_URL",
        ] {
            std::env::remove_var(cloud_setting);
        }
        // A test run inside a chro session inherits that session's server;
        // the runtime under test must not adopt (and sweep) its processes.
        std::env::remove_var(crate::runtime_identity::RUNTIME_FILE_ENV);
        std::env::remove_var("CHRO_SESSION_TOKEN");
        // Agent config files resolve from these before the home directory;
        // tests that save MCP settings must never reach the user's.
        for agent_config in [
            "CLAUDE_CONFIG_PATH",
            "CODEX_CONFIG_PATH",
            "PI_CODING_AGENT_DIR",
        ] {
            std::env::remove_var(agent_config);
        }
        home
    })
}

/// Held by tests that read or write the agents' MCP config files, which every
/// test of the process shares under the isolated home directory.
pub(crate) async fn agent_config_lock() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

/// The isolated home directory's Claude Code config file.
pub(crate) fn claude_config_file() -> PathBuf {
    isolate_config();
    dirs::home_dir()
        .expect("isolated home")
        .join(".claude.json")
}

/// This computer's cloud sign-in, which every test of the process shares.
/// Cloud is not configured until [`CloudSignIn::configure`], and no longer is
/// when the guard goes.
pub(crate) struct CloudSignIn {
    _exclusive: tokio::sync::MutexGuard<'static, ()>,
    settings: PathBuf,
}

pub(crate) async fn cloud_sign_in() -> CloudSignIn {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    CloudSignIn {
        _exclusive: LOCK.lock().await,
        settings: isolate_config().join("cloud-settings.json"),
    }
}

impl CloudSignIn {
    /// Configure cloud with both of its services at `url`.
    pub(crate) fn configure(&self, url: &str) {
        let settings = serde_json::json!({
            "control_plane_url": url, "audience": "test", "transfer_url": url,
        });
        std::fs::write(&self.settings, settings.to_string()).expect("cloud settings");
    }
}

impl Drop for CloudSignIn {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.settings);
    }
}

pub(crate) async fn app() -> TestApp {
    isolate_config();
    let dir = tempfile::tempdir().expect("test dir");
    let db_path = dir.path().join("chro.sqlite");
    let runtime = LocalRuntime::bootstrap(RuntimeOptions {
        db_path: Some(db_path.clone()),
        chats_dir: None,
    })
    .await
    .expect("runtime boots");
    // Every app of the process saves its settings to one file; start from the
    // defaults rather than from what another test saved there.
    runtime
        .update_config(|config| {
            *config = config::Config {
                executor_profile: config.executor_profile.clone(),
                ..config::Config::default()
            };
        })
        .await
        .expect("default config");
    let identity = RuntimeIdentity::new(&db_path, "http://127.0.0.1:0".to_string())
        .expect("test server identity");
    operator::set_identity(&identity);
    TestApp {
        state: AppState::new(runtime, identity),
        dir,
    }
}

impl TestApp {
    /// A git repository with one commit, registered as a project.
    pub(crate) async fn project(&self, name: &str) -> ProjectRecord {
        let repo = self.dir.path().join(name);
        init_repo(&repo);
        ProjectRecord::ensure_with_name_hint(self.state.pool(), &repo.to_string_lossy(), None)
            .await
            .expect("project")
            .project
    }

    /// A task created the way the app creates one: stored, then published.
    pub(crate) async fn task(&self, project: &ProjectRecord, title: &str) -> TaskRecord {
        let task = TaskRecord::new(project.id, title, None);
        task.insert(self.state.pool()).await.expect("task");
        self.state.runtime().events().task_created(task.id).await;
        task
    }

    pub(crate) fn pool(&self) -> &sqlx::SqlitePool {
        self.state.runtime().db().pool()
    }
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("README.md"), "# fixture\n").unwrap();
    git(path, &["init", "-q", "-b", "main"]);
    git(path, &["add", "README.md"]);
    git(path, &["commit", "-q", "-m", "fixture"]);
}

/// Run git in `dir` and return what it printed.
pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let output = process::std_command("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "chro")
        .env("GIT_AUTHOR_EMAIL", "chro@example.invalid")
        .env("GIT_COMMITTER_NAME", "chro")
        .env("GIT_COMMITTER_EMAIL", "chro@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// An id no row has.
pub(crate) fn missing_id() -> String {
    Uuid::new_v4().to_string()
}

/// Remote host keys kept in memory: the mock keychain does not keep a secret
/// from one entry to the next.
#[derive(Default)]
pub(crate) struct MemoryCredentials(
    std::sync::Mutex<
        std::collections::HashMap<local_runtime::credentials::CredentialIdentity, String>,
    >,
);

impl local_runtime::credentials::CredentialStore for MemoryCredentials {
    fn load(
        &self,
        identity: &local_runtime::credentials::CredentialIdentity,
    ) -> anyhow::Result<String> {
        self.0
            .lock()
            .unwrap()
            .get(identity)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no test credential"))
    }
    fn save(
        &self,
        identity: &local_runtime::credentials::CredentialIdentity,
        secret: &str,
    ) -> anyhow::Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert(identity.clone(), secret.to_string());
        Ok(())
    }
    fn delete(
        &self,
        identity: &local_runtime::credentials::CredentialIdentity,
    ) -> anyhow::Result<()> {
        self.0.lock().unwrap().remove(identity);
        Ok(())
    }
}

impl TestApp {
    /// Keep this app's remote hosts in its own directory with keys in memory.
    pub(crate) fn isolate_remote_hosts(&self) {
        self.state
            .runtime()
            .use_remote_hosts(local_runtime::remote_host::RemoteHosts::new(
                self.dir.path().join("remote-hosts.json"),
                std::sync::Arc::new(MemoryCredentials::default()),
            ));
    }
}

/// The profile's opt-in to remote hosts, which every test of the process
/// shares; the opt-in is gone when the guard goes.
pub(crate) struct RemoteHostsBeta {
    _exclusive: tokio::sync::MutexGuard<'static, ()>,
    path: PathBuf,
}

pub(crate) async fn remote_hosts_beta(on: bool) -> RemoteHostsBeta {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let beta = RemoteHostsBeta {
        _exclusive: LOCK.lock().await,
        path: isolate_config().join("beta-features.json"),
    };
    if on {
        std::fs::write(&beta.path, r#"{"chro:beta-features-on":["remote_hosts"]}"#)
            .expect("beta switches");
    } else {
        let _ = std::fs::remove_file(&beta.path);
    }
    beta
}

impl Drop for RemoteHostsBeta {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A host answering the Hermes agent API with `key`: capabilities, and runs
/// that complete at once with `output`.
pub(crate) async fn fake_remote_host(key: &'static str, output: &'static str) -> String {
    use axum::{
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    let authorized = move |headers: &HeaderMap| {
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            == Some(&format!("Bearer {key}"))
    };
    let app = Router::new()
        .route(
            "/v1/capabilities",
            get(move |headers: HeaderMap| async move {
                if !authorized(&headers) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                Json(serde_json::json!({"features": {
                    "run_submission": true,
                    "run_events_sse": true,
                    "runs_idempotency": {"supported": true, "durable": true},
                }}))
                .into_response()
            }),
        )
        .route(
            "/v1/runs",
            post(|| async {
                (
                    StatusCode::ACCEPTED,
                    Json(serde_json::json!({"run_id": "run_1", "status": "started"})),
                )
            }),
        )
        .route(
            "/v1/runs/:id/events",
            get(move || async move {
                let event =
                    serde_json::json!({"event": "run.completed", "output": output, "seq": 0});
                (
                    [("content-type", "text/event-stream")],
                    format!("id: 0\ndata: {event}\n\n"),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fake host binds");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    url
}

struct HeldRun(std::sync::Arc<tokio::sync::Notify>);

impl local_runtime::RunDriver for HeldRun {
    fn drive<'a>(
        &'a self,
        run: &'a local_runtime::RunContext,
    ) -> futures::future::BoxFuture<'a, local_runtime::RunEnd> {
        Box::pin(async move {
            self.0.notified().await;
            local_runtime::RunEnd::reported(if run.stop.is_cancelled() {
                executors::RunOutcome::Cancelled
            } else {
                executors::RunOutcome::Succeeded
            })
        })
    }
}

pub(crate) async fn hold(
    app: &crate::test_support::TestApp,
    run: &db::models::TaskRun,
) -> std::sync::Arc<tokio::sync::Notify> {
    let profile = db::models::AgentProfile::ensure_default_desktop_profile(app.pool())
        .await
        .unwrap();
    let mut session = db::models::TaskSession::new(run.task_id, profile, Some("turn".into()));
    session.task_run_id = Some(run.id);
    session.insert(app.pool()).await.unwrap();
    let cue = std::sync::Arc::new(tokio::sync::Notify::new());
    app.state
        .runtime()
        .start_run_with(
            local_runtime::ExecutionStartParams {
                wake_reports: Vec::new(),
                task_run_id: run.id,
                executor_session_id: session.id,
                prompt: "turn".into(),
                workspace_path: app.dir.path().to_path_buf(),
                resume_session_id: None,
                fork_session: false,
                session_title_request: None,
            },
            Box::new(HeldRun(cue.clone())),
        )
        .await
        .unwrap();
    cue
}
