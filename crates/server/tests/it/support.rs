#[cfg(not(target_os = "macos"))]
use notify::Watcher;
#[cfg(target_os = "macos")]
mod macos;
use std::path::Path;
use std::time::Duration;

/// Watch before starting work; inspect state before consuming each event so
/// coalescing and atomic renames cannot lose a readiness notification.
pub struct Changes {
    #[cfg(target_os = "macos")]
    native: macos::Notifications,
    #[cfg(not(target_os = "macos"))]
    _watcher: notify::RecommendedWatcher,
    #[cfg(not(target_os = "macos"))]
    events: tokio::sync::mpsc::UnboundedReceiver<notify::Result<notify::Event>>,
}
impl Changes {
    pub fn new(directory: &Path) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                native: macos::Notifications::new(directory),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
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
    }
    pub async fn until<T>(&mut self, mut read: impl FnMut() -> Option<T>) -> T {
        let mut notifications = 0;
        let mut last_event = None;
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                #[cfg(target_os = "macos")]
                self.native.refresh();
                if let Some(value) = read() {
                    return value;
                }
                #[cfg(target_os = "macos")]
                let event = format!("vnode flags: {}", self.native.next().await);
                #[cfg(not(target_os = "macos"))]
                // Windows can defer append notifications until the writer closes.
                // Recheck state on silence without counting a tick as an event.
                let event = match tokio::time::timeout(Duration::from_millis(25), self.events.recv()).await {
                    Ok(event) => format!("{:?}", event.expect("watcher closed").expect("filesystem event")),
                    Err(_) => continue,
                };
                last_event = Some(event);
                notifications += 1;
            }
        })
        .await
        .unwrap_or_else(|error| {
            panic!("expected filesystem state was not published: {error}; state present at deadline: {}; notifications: {notifications}; last event: {last_event:?}", read().is_some())
        })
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
    pub async fn expect_clean_exit(&mut self) {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    assert_eq!(status.code(), Some(0));
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("server did not shut down");
    }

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
            // Keep startup diagnostics independent of the runner's RUST_LOG.
            .env("CHRO_LOG", "info")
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
        .unwrap()
        .project;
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

/// Force the reader to run before the write, so success requires an actual
/// watcher notification rather than a fortunate first read.
#[cfg(unix)]
#[tokio::test]
async fn changes_observe_a_write_after_waiting_through_a_directory_alias() {
    let directory = tempfile::tempdir().unwrap();
    let alias_parent = tempfile::tempdir().unwrap();
    let alias = alias_parent.path().join("alias");
    std::os::unix::fs::symlink(directory.path(), &alias).unwrap();
    let mut changes = Changes::new(&alias);
    let path = directory.path().join("ready");
    let (send, receive) = tokio::sync::oneshot::channel();
    let writer = tokio::spawn(async move {
        receive.await.unwrap();
        std::fs::write(path, "ready").unwrap();
    });
    let mut send = Some(send);
    changes
        .until(|| {
            if let Some(send) = send.take() {
                send.send(()).unwrap();
                return None;
            }
            std::fs::read_to_string(alias.join("ready")).ok()
        })
        .await;
    writer.await.unwrap();
}

#[tokio::test]
async fn changes_observe_each_append_to_an_open_file() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("events.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    let mut changes = Changes::new(directory.path());
    for length in 1..=20 {
        let (send, receive) = tokio::sync::oneshot::channel();
        let writer = tokio::spawn(async move {
            receive.await.unwrap();
            file.write_all(b"x").unwrap();
            file.flush().unwrap();
            file
        });
        let mut send = Some(send);
        changes
            .until(|| {
                if let Some(send) = send.take() {
                    send.send(()).unwrap();
                    return None;
                }
                (std::fs::read(&path).unwrap().len() == length).then_some(())
            })
            .await;
        file = writer.await.unwrap();
    }
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn changes_recheck_state_without_a_notification() {
    let directory = tempfile::tempdir().unwrap();
    let mut changes = Changes::new(directory.path());
    let mut first = true;
    tokio::time::timeout(
        Duration::from_secs(2),
        changes.until(|| (!std::mem::take(&mut first)).then_some(())),
    )
    .await
    .expect("silent watcher prevented a second read");
}
