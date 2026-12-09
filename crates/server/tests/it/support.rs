use notify::Watcher;
use std::path::Path;
use std::time::Duration;

/// Watch before starting work; inspect state before consuming each event so
/// coalescing and atomic renames cannot lose a readiness notification.
pub struct Changes {
    _watcher: notify::RecommendedWatcher,
    events: tokio::sync::mpsc::UnboundedReceiver<notify::Result<notify::Event>>,
}
impl Changes {
    pub fn new(directory: &Path) -> Self {
        let (send, events) = tokio::sync::mpsc::unbounded_channel();
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = send.send(event);
        })
        .unwrap();
        watcher
            .watch(directory, notify::RecursiveMode::Recursive)
            .unwrap();
        Self {
            _watcher: watcher,
            events,
        }
    }
    pub async fn until<T>(&mut self, mut read: impl FnMut() -> Option<T>) -> T {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(value) = read() {
                    return value;
                }
                self.events
                    .recv()
                    .await
                    .expect("watcher closed")
                    .expect("filesystem event");
            }
        })
        .await
        .expect("expected filesystem state was not published")
    }
}

pub struct Server(std::process::Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Server {
    pub async fn start(
        directory: &Path,
        record_events: bool,
    ) -> (Self, server_contract::operator::runtime_file::RuntimeFile) {
        let mut changes = Changes::new(directory);
        let mut command = process::std_command(env!("CARGO_BIN_EXE_chro-server"));
        // A test run inside a chro session inherits that session's server
        // variables (its dev-events directory, runtime file, session token);
        // none of them may reach the server under test.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("CHRO_") {
                command.env_remove(name);
            }
        }
        command
            .args([
                "--port",
                "0",
                "--mobile-port",
                "0",
                "--no-open",
                "--db-path",
            ])
            .arg(directory.join("db.sqlite"))
            .env("CHRO_WEB_BUNDLE", directory.join("web"))
            .env("CHRO_CONFIG_PATH", directory.join("config.json"))
            .env("CHRO_ASSET_DIR", directory)
            .env("CHRO_USER_DATA_DIR", directory)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if record_events {
            command
                .env("CHRO_DEV_EVENTS", "1")
                .env("CHRO_DEV_EVENTS_DIR", directory.join("events"));
        }
        let mut server = Self(command.spawn().unwrap());
        let runtime = changes
            .until(|| {
                assert!(
                    server.0.try_wait().unwrap().is_none(),
                    "server exited before publishing discovery"
                );
                server_contract::operator::runtime_file::read(&directory.join("runtime.json")).ok()
            })
            .await;
        (server, runtime)
    }
}

pub struct Workspace {
    pub server: Server,
    pub runtime: server_contract::operator::runtime_file::RuntimeFile,
    pub pool: sqlx::SqlitePool,
    pub project: db::models::ProjectRecord,
    pub checkout: std::path::PathBuf,
    pub worktree: std::path::PathBuf,
}
impl Workspace {
    pub async fn new(directory: &Path, name: &str) -> Self {
        let checkout = directory.join("checkout");
        let worktree = directory.join("worktree");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(checkout.join("note.md"), "project\n").unwrap();
        std::fs::write(worktree.join("note.md"), "before\n").unwrap();
        let (server, runtime) = Server::start(directory, false).await;
        let pool = sqlx::SqlitePool::connect(&format!(
            "sqlite://{}",
            directory.join("db.sqlite").display()
        ))
        .await
        .unwrap();
        let project = db::models::ProjectRecord::ensure_with_name_hint(
            &pool,
            &checkout.to_string_lossy(),
            Some(name),
        )
        .await
        .unwrap();
        Self {
            server,
            runtime,
            pool,
            project,
            checkout,
            worktree,
        }
    }
}
