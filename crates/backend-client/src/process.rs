//! Launch policy for isolated children and independently resident servers.

use std::io::Write as _;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
use tokio::io::AsyncReadExt as _;
use tokio::process::Child;

/// Environment variable overriding where the server binary lives.
pub const SERVER_BIN_ENV: &str = "CHRO_GPUI_SERVER_BIN";
/// Environment variable overriding the server database path. Pointing this at
/// the original desktop app's database lets both frontends share state during
/// side-by-side comparison; the default is an isolated file.
pub const SERVER_DB_ENV: &str = "CHRO_GPUI_SERVER_DB";
/// Directory containing the bundled `chro` CLI. The pinned server prepends
/// this directory to executor `PATH`, which lets agents invoke `chro session ...`
/// without knowing the application bundle layout.
pub const CLI_DIR_ENV: &str = "CHRO_CLI_DIR";
/// Bearer token required by every HTTP and WebSocket sidecar route.
pub const AUTH_TOKEN_ENV: &str = "CHRO_API_TOKEN";
/// Exact authenticated discovery record inherited by bundled CLI processes.
pub const DISCOVERY_PATH_ENV: &str = "CHRO_SIDECAR_DISCOVERY";
/// Local-only JSONL destination inherited by the embedded server.
pub const DEV_EVENTS_DIR_ENV: &str = "CHRO_DEV_EVENTS_DIR";
pub const DISCOVERY_FILE_NAME: &str = "sidecar-v1.json";

/// Hidden mode used when the GUI re-executes its own binary as the backend.
pub const EMBEDDED_SERVER_ARG: &str = "--chro-embedded-server";
const WATCHDOG_ARG: &str = "--chro-sidecar-watchdog";

/// Find the server executable. Normal launches re-execute the current app,
/// whose binary contains the imported `chro-server` implementation. An
/// explicit path remains available for compatibility and integration tests.
pub fn resolve_binary(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        bail!("configured backend binary not found: {}", path.display());
    }
    if let Ok(env_path) = std::env::var(SERVER_BIN_ENV) {
        let path = PathBuf::from(env_path);
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "{SERVER_BIN_ENV} points at a missing file: {}",
            path.display()
        );
    }
    std::env::current_exe().context("resolve current app for embedded backend mode")
}

fn which_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Walk the desktop port range, honoring a configured starting port.
pub fn pick_free_port() -> Result<u16> {
    let start = desktop_start_port(std::env::var("CHRO_DESKTOP_SERVER_PORT").ok().as_deref());
    pick_free_port_from(start)
}

fn desktop_start_port(value: Option<&str>) -> u16 {
    value
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port != 0)
        .unwrap_or(4310)
}

fn pick_free_port_from(start: u16) -> Result<u16> {
    for port in start..=u16::MAX {
        match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => return Ok(listener.local_addr()?.port()),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => return Err(error).context("probe desktop loopback port"),
        }
    }
    bail!("exhausted desktop loopback port range")
}

fn perf_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Everything needed to launch the server, precomputed so the argument shape
/// is testable without spawning.
#[derive(Clone)]
pub struct LaunchSpec {
    pub binary: PathBuf,
    pub embedded: bool,
    pub port: u16,
    pub db_path: PathBuf,
    pub config_path: Option<PathBuf>,
    pub dev_events_dir: Option<PathBuf>,
    pub auth_token: Arc<str>,
    pub discovery_path: PathBuf,
    pub profile: BackendProfile,
    /// `--chats-dir`; `None` leaves the folder to the server.
    pub chats_dir: Option<PathBuf>,
}

/// Process lifetime and phone listener are one policy. Paired phones dial the
/// endpoint they were given at pairing, so the port must survive restarts for
/// the database those phones belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendProfile {
    /// The server's own plan: the port remembered beside the database, then
    /// the default port and its fallbacks. For the user's own database.
    User,
    /// Any free port, never remembered. For tests and isolated profiles, so
    /// they cannot take the ports phones paired with the user's database dial.
    Isolated,
}

impl std::fmt::Debug for LaunchSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LaunchSpec")
            .field("binary", &self.binary)
            .field("embedded", &self.embedded)
            .field("port", &self.port)
            .field("db_path", &self.db_path)
            .field("config_path", &self.config_path)
            .field("dev_events_dir", &self.dev_events_dir)
            .field("auth_token", &"<redacted>")
            .field("discovery_path", &self.discovery_path)
            .field("profile", &self.profile)
            .field("chats_dir", &self.chats_dir)
            .finish()
    }
}

impl LaunchSpec {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The argv tail passed to the binary.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::with_capacity(10);
        if self.embedded {
            args.push(EMBEDDED_SERVER_ARG.into());
        }
        args.extend([
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            self.port.to_string(),
        ]);
        if self.profile == BackendProfile::Isolated {
            args.extend(["--mobile-port".into(), "0".into()]);
        }
        args.extend([
            "--db-path".into(),
            self.db_path.to_string_lossy().into_owned(),
            "--no-open".into(),
        ]);
        if let Some(chats_dir) = &self.chats_dir {
            args.extend([
                "--chats-dir".into(),
                chats_dir.to_string_lossy().into_owned(),
            ]);
        }
        if perf_enabled(std::env::var("CHRO_PERF").ok().as_deref()) {
            args.push("--perf".into());
        }
        args
    }
}

/// An attached server outlives this handle. Only isolated children have a guard.
pub enum ServerProcess {
    Spawned(Box<SpawnedServer>),
    Attached(Box<crate::resident::Attachment>),
}

pub struct SpawnedServer {
    child: Child,
    guard: Option<IsolatedGuard>,
    spec: LaunchSpec,
}

struct IsolatedGuard {
    watchdog: Child,
    stderr_task: tokio::task::JoinHandle<()>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SidecarDiscovery {
    schema_version: u32,
    pid: u32,
    base_url: String,
    token: String,
}

impl ServerProcess {
    pub fn launch(spec: LaunchSpec) -> Result<ServerProcess> {
        if let Some(parent) = spec.db_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create db dir {}", parent.display()))?;
        }
        if let Some(parent) = spec.config_path.as_ref().and_then(|path| path.parent()) {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create config dir {}", parent.display()))?;
        }
        let mut command = ::process::tokio_command(&spec.binary);
        use std::process::Stdio;
        let isolated = spec.profile == BackendProfile::Isolated;
        command
            .args(spec.args())
            .env(DISCOVERY_PATH_ENV, &spec.discovery_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(isolated);
        if isolated {
            command
                .env("CHRO_PARENT_PID", std::process::id().to_string())
                .env(AUTH_TOKEN_ENV, spec.auth_token.as_ref())
                .stderr(Stdio::piped());
        } else {
            // Let the server mint its own credential. Never inherit a launcher
            // token from an unrelated session or keep a pipe to the UI.
            command
                .env_remove("CHRO_PARENT_PID")
                .env_remove(AUTH_TOKEN_ENV)
                .stderr(Stdio::null());
            #[cfg(unix)]
            // SAFETY: setsid is async-signal-safe. No allocations or locks
            // between fork and exec.
            unsafe {
                unsafe extern "C" {
                    fn setsid() -> i32;
                }
                command.pre_exec(|| {
                    if setsid() < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            #[cfg(windows)]
            command.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        }
        if std::env::var_os("RUST_LOG").is_none() {
            command.env("RUST_LOG", "info,tower_http=debug,server=debug,local_runtime=debug,runtime=debug,executors=debug");
        }
        if let Some(dev_events_dir) = &spec.dev_events_dir {
            command.env(DEV_EVENTS_DIR_ENV, dev_events_dir);
        }
        if std::env::var_os(CLI_DIR_ENV).is_none() {
            if let Some(cli_dir) = resolve_cli_dir() {
                command.env(CLI_DIR_ENV, cli_dir);
            }
        }
        // A CLI --data-dir override lives in the parent's settings OnceLock;
        // the re-executed server must receive that same profile explicitly.
        if let Some(profile) = settings::isolated_app_data_dir() {
            command.env("CHRO_GPUI_DATA_DIR", profile);
        }
        if let Some(config_path) = &spec.config_path {
            command.env("CHRO_CONFIG_PATH", config_path);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("spawn {}", spec.binary.display()))?;
        let guard = if isolated {
            let stderr = child.stderr.take().context("missing isolated stderr")?;
            let watchdog = spawn_watchdog(
                std::process::id(),
                child.id().context("missing backend pid")?,
            )?;
            crate::auth::register(&spec.base_url(), spec.auth_token.clone());
            Some(IsolatedGuard {
                watchdog,
                stderr_task: tokio::spawn(capture_sidecar_stderr(stderr)),
            })
        } else {
            None
        };
        tracing::info!(
            target: "backend",
            binary = %spec.binary.display(),
            port = spec.port,
            "backend server spawned"
        );
        Ok(Self::Spawned(Box::new(SpawnedServer {
            child,
            guard,
            spec,
        })))
    }

    pub fn attachment(&self) -> Option<&crate::resident::Attachment> {
        match self {
            Self::Attached(server) => Some(server),
            Self::Spawned(_) => None,
        }
    }

    pub fn base_url(&self) -> String {
        match self {
            Self::Attached(server) => server.base_url().to_owned(),
            Self::Spawned(server) => server.spec.base_url(),
        }
    }

    pub fn publish_discovery(&self) -> Result<()> {
        let Self::Spawned(server) = self else {
            return Ok(());
        };
        if server.guard.is_none() {
            return Ok(());
        }
        let record = SidecarDiscovery {
            schema_version: 1,
            pid: server
                .child
                .id()
                .context("running backend has no process id")?,
            base_url: self.base_url(),
            token: server.spec.auth_token.to_string(),
        };
        write_private_json(&server.spec.discovery_path, &record)
    }

    pub fn is_running(&mut self) -> bool {
        match self {
            Self::Spawned(server) => matches!(server.child.try_wait(), Ok(None)),
            Self::Attached(server) => server.local_process_alive().unwrap_or(true),
        }
    }

    #[cfg(windows)]
    pub async fn drain_isolated(&self) -> Result<()> {
        let Self::Spawned(server) = self else {
            bail!("not an isolated process")
        };
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?
            .post(format!("{}/v1/backend/drain", self.base_url()))
            .header(
                server_contract::operator::routes::HEADER_CONTRACT_REV,
                server_contract::operator::CONTRACT_REV,
            )
            .bearer_auth(server.spec.auth_token.as_ref())
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn shutdown(&mut self) -> Result<()> {
        match self {
            Self::Attached(server) => server.stop().await,
            Self::Spawned(server) => {
                stop_child(&mut server.child, "backend sidecar").await?;
                if let Some(guard) = &mut server.guard {
                    guard.stderr_task.abort();
                    stop_child(&mut guard.watchdog, "sidecar watchdog").await?;
                }
                Ok(())
            }
        }
    }
}

fn cli_binary_name() -> String {
    format!("chro{}", std::env::consts::EXE_SUFFIX)
}

/// Locate the CLI next to the trusted GUI executable or in its cargo-bundle
/// resource directory. Anchoring this lookup to the GUI (rather than an
/// arbitrary server override) prevents an unverified adjacent binary from
/// being prepended to every executor's PATH. A PATH lookup remains for source
/// checkouts where the CLI was installed instead of co-built.
fn resolve_cli_dir() -> Option<PathBuf> {
    let cli_name = cli_binary_name();
    std::env::current_exe()
        .ok()
        .and_then(|executable| packaged_cli_sibling(&executable))
        .and_then(|cli| cli.parent().map(Path::to_path_buf))
        .or_else(development_cli_dir)
        .or_else(|| which_in_path(&cli_name).and_then(|cli| cli.parent().map(Path::to_path_buf)))
}

#[cfg(debug_assertions)]
fn development_cli_dir() -> Option<PathBuf> {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)?;
    let cli = workspace_root.join("target/debug").join(cli_binary_name());
    cli.is_file().then(|| cli.parent().unwrap().to_path_buf())
}

#[cfg(not(debug_assertions))]
fn development_cli_dir() -> Option<PathBuf> {
    None
}

fn packaged_cli_sibling(executable: &Path) -> Option<PathBuf> {
    let name = cli_binary_name();
    let parent = executable.parent()?;
    let candidates = [
        executable.with_file_name(&name),
        parent.join("bundle-resources").join(&name),
        parent
            .join("Resources")
            .join("bundle-resources")
            .join(&name),
        parent
            .parent()
            .map(|contents| {
                contents
                    .join("Resources")
                    .join("bundle-resources")
                    .join(&name)
            })
            .unwrap_or_default(),
    ];
    candidates.into_iter().find(|candidate| candidate.is_file())
}

async fn stop_child(child: &mut Child, label: &str) -> Result<()> {
    if child
        .try_wait()
        .with_context(|| format!("poll {label}"))?
        .is_none()
    {
        #[cfg(unix)]
        {
            let pid = child.id().context("running child has no pid")?;
            let system = System::new_all();
            let process = system
                .process(Pid::from_u32(pid))
                .with_context(|| format!("find {label} process {pid}"))?;
            if !process.kill_with(Signal::Term).unwrap_or(false) {
                child
                    .start_kill()
                    .with_context(|| format!("terminate {label}"))?;
            }
        }
        #[cfg(not(unix))]
        child
            .start_kill()
            .with_context(|| format!("terminate {label}"))?;

        match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
            Ok(status) => {
                status.with_context(|| format!("wait for {label}"))?;
            }
            Err(_) => {
                child
                    .start_kill()
                    .with_context(|| format!("force terminate {label}"))?;
                child
                    .wait()
                    .await
                    .with_context(|| format!("wait for forced {label} termination"))?;
            }
        }
    }
    Ok(())
}

impl Drop for SpawnedServer {
    fn drop(&mut self) {
        let Some(guard) = &mut self.guard else { return };
        remove_owned_discovery(&self.spec.discovery_path, &self.spec.auth_token);
        crate::auth::unregister(&self.spec.base_url(), &self.spec.auth_token);
        let _ = self.child.start_kill();
        let _ = guard.watchdog.start_kill();
        guard.stderr_task.abort();
    }
}

fn write_private_json(path: &Path, value: &SidecarDiscovery) -> Result<()> {
    let parent = path.parent().context("sidecar discovery has no parent")?;
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    let temporary = parent.join(format!(
        ".{DISCOVERY_FILE_NAME}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    drop(file);
    #[cfg(windows)]
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.into());
    }
    Ok(())
}

fn remove_owned_discovery(path: &Path, token: &str) {
    let owned = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SidecarDiscovery>(&bytes).ok())
        .is_some_and(|record| record.token == token);
    if owned {
        let _ = std::fs::remove_file(path);
    }
}

async fn capture_sidecar_stderr(mut stderr: tokio::process::ChildStderr) {
    let mut buffer = [0_u8; 4 * 1024];
    loop {
        let read = match stderr.read(&mut buffer).await {
            Ok(0) => return,
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(target: "backend_sidecar", %error, "failed to read backend stderr");
                return;
            }
        };
        let chunk = scrub_sidecar_diagnostic(&String::from_utf8_lossy(&buffer[..read]));
        let chunk = chunk.trim();
        if !chunk.is_empty() {
            tracing::warn!(target: "backend_sidecar", message = %chunk, "backend stderr");
        }
    }
}

fn scrub_sidecar_diagnostic(input: &str) -> String {
    let mut output = input
        .chars()
        .map(|character| {
            if character.is_control() && !matches!(character, '\n' | '\r' | '\t') {
                '�'
            } else {
                character
            }
        })
        .collect::<String>();
    // Windows need not define HOME; redact the native user profile too.
    let homes = [
        std::env::var("HOME").ok(),
        directories::BaseDirs::new().and_then(|dirs| dirs.home_dir().to_str().map(str::to_owned)),
    ];
    for home in homes.into_iter().flatten().filter(|home| !home.is_empty()) {
        output = redact_sidecar_home_path(&output, &home);
    }
    for marker in [
        "Bearer ",
        "bearer ",
        "token=",
        "access_token=",
        "api_key=",
        "apikey=",
        "password=",
        "secret=",
        "signature=",
        "\"token\":\"",
        "\"access_token\":\"",
        "\"api_key\":\"",
        "\"password\":\"",
        "\"secret\":\"",
    ] {
        output = redact_sidecar_values_after(&output, marker);
    }
    for prefix in ["github_pat_", "ghp_", "sk-", "xoxb-", "xoxp-"] {
        output = redact_sidecar_prefixed_tokens(&output, prefix);
    }
    output
}

fn redact_sidecar_home_path(input: &str, home: &str) -> String {
    let forward = home.replace('\\', "/");
    let escaped = home.replace('\\', "\\\\");
    [home, forward.as_str(), escaped.as_str()]
        .into_iter()
        .fold(input.to_owned(), |text, path| text.replace(path, "<home>"))
}

fn redact_sidecar_values_after(input: &str, marker: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(index) = remaining.find(marker) {
        let value = &remaining[index + marker.len()..];
        output.push_str(&remaining[..index + marker.len()]);
        output.push_str("<redacted>");
        let redacted_len = value
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '&' | '"' | '\'' | ',' | '}' | ']')
            })
            .unwrap_or(value.len());
        remaining = &value[redacted_len..];
    }
    output.push_str(remaining);
    output
}

fn redact_sidecar_prefixed_tokens(input: &str, prefix: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(index) = remaining.find(prefix) {
        output.push_str(&remaining[..index]);
        output.push_str("<redacted>");
        let token = &remaining[index..];
        let token_len = token
            .find(|character: char| {
                character.is_whitespace()
                    || matches!(character, '&' | '"' | '\'' | ',' | ')' | '}' | ']')
            })
            .unwrap_or(token.len());
        remaining = &token[token_len..];
    }
    output.push_str(remaining);
    output
}

fn spawn_watchdog(parent_pid: u32, child_pid: u32) -> Result<Child> {
    let executable = std::env::current_exe().context("resolve sidecar watchdog executable")?;
    let mut command = ::process::tokio_command(executable);
    command
        .arg(WATCHDOG_ARG)
        .arg(parent_pid.to_string())
        .arg(child_pid.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("spawn sidecar watchdog")
}

/// Run the hidden watchdog process when the executable was invoked in that
/// mode. The desktop entry point calls this before initializing GPUI.
pub fn run_sidecar_watchdog_from_args() -> Result<bool> {
    let mut args = std::env::args_os();
    let _executable = args.next();
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WATCHDOG_ARG)) {
        return Ok(false);
    }
    let parent_pid = parse_watchdog_pid(args.next(), "parent")?;
    let child_pid = parse_watchdog_pid(args.next(), "child")?;
    if args.next().is_some() {
        bail!("sidecar watchdog received unexpected arguments");
    }
    watch_sidecar(parent_pid, child_pid, Duration::from_millis(200));
    Ok(true)
}

fn parse_watchdog_pid(value: Option<std::ffi::OsString>, label: &str) -> Result<u32> {
    value
        .and_then(|value| value.into_string().ok())
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .with_context(|| format!("sidecar watchdog has an invalid {label} pid"))
}

fn watch_sidecar(parent_pid: u32, child_pid: u32, interval: Duration) {
    let parent_pid = Pid::from_u32(parent_pid);
    let child_pid = Pid::from_u32(child_pid);
    let initial = System::new_all();
    let parent_started = initial
        .process(parent_pid)
        .map(|process| process.start_time());
    let Some(child_started) = initial
        .process(child_pid)
        .map(|process| process.start_time())
    else {
        return;
    };

    loop {
        // A watchdog must itself be effectively idle. `System::new_all()`
        // refreshes CPU, memory, command lines, and other metadata for every
        // process on the machine; doing that five times per second consumed a
        // substantial fraction of a core on macOS. Build an empty snapshot and
        // request only the two identities needed for this ownership check.
        // A fresh snapshot also means a dead PID cannot survive as a stale
        // `Process` entry when `ProcessesToUpdate::Some` is used.
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[parent_pid, child_pid]),
            ProcessRefreshKind::new(),
        );
        let child_alive = process_matches(&system, child_pid, child_started);
        if !child_alive {
            return;
        }
        let parent_alive =
            parent_started.is_some_and(|started| process_matches(&system, parent_pid, started));
        if !parent_alive {
            terminate_matching_process(child_pid, child_started);
            return;
        }
        std::thread::sleep(interval);
    }
}

fn process_matches(system: &System, pid: Pid, started: u64) -> bool {
    system
        .process(pid)
        .is_some_and(|process| process.start_time() == started)
}

fn terminate_matching_process(pid: Pid, started: u64) {
    let system = System::new_all();
    if let Some(process) = system
        .process(pid)
        .filter(|process| process.start_time() == started)
    {
        let _ = process
            .kill_with(Signal::Term)
            .unwrap_or_else(|| process.kill());
    }
    std::thread::sleep(Duration::from_secs(1));
    let system = System::new_all();
    if let Some(process) = system
        .process(pid)
        .filter(|process| process.start_time() == started)
    {
        let _ = process.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_spec_builds_the_sidecar_argv() {
        let spec = LaunchSpec {
            binary: PathBuf::from("/opt/bin/chro-server"),
            embedded: false,
            port: 4321,
            db_path: PathBuf::from("/data/server.db"),
            config_path: Some(PathBuf::from("/data/config.json")),
            dev_events_dir: Some(PathBuf::from("/data/dev-events/backend")),
            auth_token: Arc::from("test-sidecar-token-that-is-never-logged"),
            discovery_path: PathBuf::from("/data/sidecar-v1.json"),
            profile: BackendProfile::Isolated,
            chats_dir: None,
        };
        assert_eq!(
            spec.args(),
            vec![
                "--host",
                "127.0.0.1",
                "--port",
                "4321",
                "--mobile-port",
                "0",
                "--db-path",
                "/data/server.db",
                "--no-open"
            ]
        );
        assert_eq!(spec.base_url(), "http://127.0.0.1:4321");
        assert_eq!(
            spec.config_path.as_deref(),
            Some(std::path::Path::new("/data/config.json"))
        );
        assert_eq!(
            spec.dev_events_dir.as_deref(),
            Some(std::path::Path::new("/data/dev-events/backend"))
        );
        assert!(!format!("{spec:?}").contains("test-sidecar-token"));

        let embedded = LaunchSpec {
            embedded: true,
            ..spec
        };
        assert_eq!(embedded.args().first().unwrap(), EMBEDDED_SERVER_ARG);
    }

    #[test]
    fn remembered_profile_leaves_the_choice_to_the_server() {
        // Without `--mobile-port` the server tries the port it remembered
        // beside the database first, so paired phones keep their endpoint
        // across launches.
        let spec = LaunchSpec {
            binary: PathBuf::from("/opt/bin/chro-server"),
            embedded: true,
            port: 4321,
            db_path: PathBuf::from("/data/server.db"),
            config_path: None,
            dev_events_dir: None,
            auth_token: Arc::from("test-sidecar-token-that-is-never-logged"),
            discovery_path: PathBuf::from("/data/sidecar-v1.json"),
            profile: BackendProfile::User,
            chats_dir: None,
        };
        assert_eq!(
            spec.args(),
            vec![
                EMBEDDED_SERVER_ARG,
                "--host",
                "127.0.0.1",
                "--port",
                "4321",
                "--db-path",
                "/data/server.db",
                "--no-open"
            ]
        );
    }

    #[test]
    fn a_chats_folder_is_passed_to_the_server() {
        let spec = LaunchSpec {
            binary: PathBuf::from("/opt/bin/chro-server"),
            embedded: true,
            port: 4321,
            db_path: PathBuf::from("/data/server.db"),
            config_path: None,
            dev_events_dir: None,
            auth_token: Arc::from("test-sidecar-token-that-is-never-logged"),
            discovery_path: PathBuf::from("/data/sidecar-v1.json"),
            profile: BackendProfile::User,
            chats_dir: Some(PathBuf::from("/Users/me/Documents/Chro")),
        };
        assert_eq!(
            spec.args()[spec.args().len() - 2..],
            ["--chats-dir", "/Users/me/Documents/Chro"]
        );
    }

    #[test]
    fn desktop_ports_walk_from_the_requested_start() {
        assert_eq!(desktop_start_port(None), 4310);
        assert_eq!(desktop_start_port(Some("4321")), 4321);
        assert_eq!(desktop_start_port(Some("invalid")), 4310);
        assert_eq!(desktop_start_port(Some("0")), 4310);
        let occupied = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let start = occupied.local_addr().unwrap().port();
        if start < u16::MAX {
            assert!(pick_free_port_from(start).unwrap() > start);
        }
        assert!(perf_enabled(Some("1")));
        assert!(!perf_enabled(Some("true")));
        assert!(!perf_enabled(Some("0")));
        assert!(!perf_enabled(None));
    }

    #[test]
    fn pick_free_port_returns_a_nonzero_port() {
        let port = pick_free_port().unwrap();
        assert_ne!(port, 0);
    }

    #[test]
    fn sidecar_stderr_scrubs_paths_credentials_and_control_bytes() {
        let dirs = directories::BaseDirs::new().expect("native user profile");
        let home = dirs.home_dir().to_str().unwrap();
        let scrubbed = scrub_sidecar_diagnostic(&format!(
            "db={home}/server.db token=secret-value Bearer auth-value \u{1} github_pat_example"
        ));
        assert!(scrubbed.contains("db=<home>/server.db"));
        assert!(scrubbed.contains("token=<redacted>"));
        assert!(scrubbed.contains("Bearer <redacted>"));
        assert!(!scrubbed.contains("secret-value"));
        assert!(!scrubbed.contains("auth-value"));
        assert!(!scrubbed.contains("github_pat_example"));
        assert!(!scrubbed.contains('\u{1}'));
    }

    #[test]
    fn sidecar_stderr_scrubs_native_forward_and_json_escaped_windows_home_paths() {
        let scrubbed = redact_sidecar_home_path(
            r"native=C:\Users\Alice\project forward=C:/Users/Alice/project json=C:\\Users\\Alice\\project",
            r"C:\Users\Alice",
        );
        assert_eq!(
            scrubbed,
            r"native=<home>\project forward=<home>/project json=<home>\\project"
        );
    }

    #[test]
    fn resolve_binary_prefers_the_explicit_path_and_validates_it() {
        let dir = std::env::temp_dir().join("backend-client-test-resolve");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("fake-server");
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();

        assert_eq!(resolve_binary(Some(&bin)).unwrap(), bin);
        let missing = dir.join("missing");
        assert!(resolve_binary(Some(&missing)).is_err());
    }

    #[test]
    fn packaged_cli_dir_is_resolved_next_to_the_trusted_gui_executable() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir
            .path()
            .join(format!("chro-gpui{}", std::env::consts::EXE_SUFFIX));
        let cli = dir.path().join(cli_binary_name());
        std::fs::write(&app, b"app").unwrap();
        assert_eq!(packaged_cli_sibling(&app), None);
        std::fs::write(&cli, b"cli").unwrap();
        assert_eq!(packaged_cli_sibling(&app), Some(cli));
    }

    #[test]
    fn packaged_cli_is_resolved_from_windows_msi_resources() {
        let dir = tempfile::tempdir().unwrap();
        let resources = dir.path().join("bundle-resources");
        std::fs::create_dir_all(&resources).unwrap();
        let app = dir
            .path()
            .join(format!("chro-gpui{}", std::env::consts::EXE_SUFFIX));
        let cli = resources.join(cli_binary_name());
        std::fs::write(&app, b"app").unwrap();
        std::fs::write(&cli, b"cli").unwrap();
        assert_eq!(packaged_cli_sibling(&app), Some(cli));
    }

    #[test]
    fn packaged_cli_dir_is_resolved_from_bundle_resources() {
        let dir = tempfile::tempdir().unwrap();
        let executable_dir = dir.path().join("Chro.app/Contents/MacOS");
        let resources = dir
            .path()
            .join("Chro.app/Contents/Resources/bundle-resources");
        std::fs::create_dir_all(&executable_dir).unwrap();
        std::fs::create_dir_all(&resources).unwrap();
        let app = executable_dir.join(format!("chro-gpui{}", std::env::consts::EXE_SUFFIX));
        let cli = resources.join(cli_binary_name());
        std::fs::write(&app, b"app").unwrap();
        std::fs::write(&cli, b"cli").unwrap();
        assert_eq!(packaged_cli_sibling(&app), Some(cli));
    }

    #[cfg(unix)]
    #[test]
    fn watchdog_terminates_the_exact_sidecar_after_parent_exit() {
        let mut observed_parent = ::process::std_command("sleep").arg("0.05").spawn().unwrap();
        let parent_pid = observed_parent.id();
        let mut sidecar = ::process::std_command("sleep").arg("30").spawn().unwrap();
        let sidecar_pid = sidecar.id();
        observed_parent.wait().unwrap();

        watch_sidecar(parent_pid, sidecar_pid, Duration::from_millis(10));

        let status = sidecar.wait().unwrap();
        assert!(!status.success());
    }
}
