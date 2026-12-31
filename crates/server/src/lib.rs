use std::fs::OpenOptions;

use anyhow::{anyhow, Context};
use axum::middleware;
use fd_lock::RwLock as FileRwLock;
use local_runtime::LocalRuntime;
use local_runtime::RuntimeOptions;
use tower_http::trace::TraceLayer;
use tracing::info;

use args::ServerArgs;
use shutdown::shutdown_signal;

const DEV_EVENTS_DIR_ENV: &str = "CHRO_DEV_EVENTS_DIR";

// The fixture import writes arbitrary rows into the database it serves. It
// exists for test and parity-harness builds; the release and preview
// profiles (no debug assertions) refuse to build it.
#[cfg(all(feature = "parity-fixture", not(debug_assertions)))]
compile_error!(
    "the `parity-fixture` feature is for debug builds only; never ship it in a release build"
);

mod agent_sign_in;
mod app_state;
pub mod args;
mod asset_roots;
mod auth;
mod backend;
mod constants;
mod cors;
mod errors;
mod git_failure;
mod helpers;
pub(crate) mod identifiers;
#[allow(clippy::result_large_err)]
mod mobile;
mod operator;
mod parent_watch;
mod perf;
mod routes;
mod runtime_identity;
mod server_log;
mod shutdown;
mod startup_gate;
#[cfg(test)]
mod test_support;
mod web_session;

pub(crate) use app_state::AppState;
pub(crate) use constants::MAX_IMAGE_UPLOAD_BYTES;
pub(crate) use errors::ApiError;
pub(crate) use helpers::format_system_time;

/// Shared by all sessions on one guest. State probes do not count as use.
#[derive(Clone)]
struct GuestActivity(std::sync::Arc<std::sync::Mutex<GuestIdle>>);

struct GuestIdle {
    since: std::time::Instant,
    transfers: u32,
    paused: bool,
}

impl GuestIdle {
    fn observe(
        &mut self,
        now: std::time::Instant,
        turns: u32,
        sign_ins: u32,
        clients: u32,
    ) -> bool {
        if turns != 0 || sign_ins != 0 || clients != 0 || self.transfers != 0 {
            self.since = now;
            return false;
        }
        let minutes = server_contract::CLOUD_IDLE_TIMEOUT_MINUTES;
        !self.paused
            && now.saturating_duration_since(self.since)
                >= std::time::Duration::from_secs(u64::from(minutes) * 60)
    }
}

/// A guest can request a normal stop only for its own boot. Never follow a
/// redirect with the management credential or put it in a URL or log.
struct IdleNotifier {
    client: reqwest::Client,
    url: reqwest::Url,
    token: String,
    generation: u64,
    notified: bool,
    retry_at: Option<std::time::Instant>,
}

impl IdleNotifier {
    fn configured(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let base = get("CHRO_CLOUD_CONTROL_PLANE_URL")?;
        let mut url = local_runtime::cloud::validate_url(&base).ok()?;
        let id = get("CHRO_CLOUD_INSTANCE_ID").or_else(|| get("CHRO_INSTANCE_ID"))?;
        let token = get("CHRO_CLOUD_OPS_TOKEN").or_else(|| get("INSTANCE_OPS_TOKEN"))?;
        let generation = get("CHRO_CLOUD_GENERATION")
            .or_else(|| get("CHRO_BOOT_GENERATION"))?
            .parse()
            .ok()?;
        if generation == 0
            || token.trim().is_empty()
            || id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["v1", "instances", &id, "idle"]);
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(40))
            .build()
            .ok()?;
        Some(Self {
            client,
            url,
            token,
            generation,
            notified: false,
            retry_at: None,
        })
    }

    async fn observe(&mut self, idle: bool, now: std::time::Instant) {
        if !idle {
            self.notified = false;
            self.retry_at = None;
            return;
        }
        if self.notified || self.retry_at.is_some_and(|deadline| now < deadline) {
            return;
        }
        self.notified = self
            .client
            .post(self.url.clone())
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"generation": self.generation}))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success());
        if !self.notified {
            self.retry_at = Some(now + std::time::Duration::from_secs(60));
            tracing::warn!("Cloud idle notification was not acknowledged");
        }
    }
}

impl GuestActivity {
    fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(GuestIdle {
            since: std::time::Instant::now(),
            transfers: 0,
            paused: false,
        })))
    }

    fn admit(&self) -> Result<GuestTransfer, axum::http::StatusCode> {
        let mut idle = self.0.lock().unwrap();
        if idle.paused {
            return Err(axum::http::StatusCode::CONFLICT);
        }
        idle.transfers += 1;
        Ok(GuestTransfer {
            activity: self.clone(),
        })
    }

    fn pause(&self) -> u32 {
        let mut idle = self.0.lock().unwrap();
        idle.paused = true;
        idle.transfers
    }

    fn resume(&self) {
        let mut idle = self.0.lock().unwrap();
        idle.paused = false;
        idle.since = std::time::Instant::now();
    }

    async fn monitor(self, state: AppState, mut notifier: Option<IdleNotifier>) {
        let mut changes = state.runtime().events().subscribe_runs();
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = timer.tick() => {}
                _ = changes.recv() => {
                    self.0.lock().unwrap().since = std::time::Instant::now();
                }
            }
            // If SQLite is unavailable, start the idle interval over.
            let turns = state.running_turns().await.unwrap_or(1);
            let sign_ins = state.agent_sign_ins.active_count().await;
            let now = std::time::Instant::now();
            let idle =
                self.0
                    .lock()
                    .unwrap()
                    .observe(now, turns, sign_ins, state.connected_clients());
            if let Some(notifier) = &mut notifier {
                notifier.observe(idle, now).await;
            }
        }
    }
}

struct GuestTransfer {
    activity: GuestActivity,
}

impl Drop for GuestTransfer {
    fn drop(&mut self) {
        let mut idle = self.activity.0.lock().unwrap();
        idle.transfers -= 1;
        idle.since = std::time::Instant::now();
    }
}

fn guest_work(method: &axum::http::Method, path: &str) -> bool {
    path.starts_with("/git/")
        || (path.starts_with("/rpc/cloud/")
            && (*method != axum::http::Method::GET || path.ends_with("/agent-session")))
        || (path.starts_with("/rpc/agent-sign-in/") && *method == axum::http::Method::POST)
}

async fn track_guest_work(
    axum::Extension(activity): axum::Extension<GuestActivity>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response, axum::http::StatusCode> {
    use futures::StreamExt;
    if !guest_work(request.method(), request.uri().path()) {
        return Ok(next.run(request).await);
    }
    let transfer = activity.admit()?;
    // Git and LFS can spend most of the request streaming the response.
    Ok(next.run(request).await.map(move |body| {
        axum::body::Body::from_stream(body.into_data_stream().inspect(move |_| {
            let _ = &transfer;
        }))
    }))
}

/// Raise this process's open descriptor limit to the hard maximum and report
/// the limit left in effect. macOS launches apps with a soft limit of 256,
/// which a workspace of native views, live streams and agent processes
/// exhausts; the first symptom is writes failing with `Too many open files`.
/// Every entry point of the desktop binary calls this before opening anything,
/// so spawned children inherit the raised limit too.
#[cfg(unix)]
pub fn raise_fd_limit() -> Option<u64> {
    match rlimit::Resource::NOFILE.get() {
        Ok((soft, hard)) => {
            if soft >= hard {
                return Some(soft);
            }
            match rlimit::Resource::NOFILE.set(hard, hard) {
                Ok(()) => Some(hard),
                Err(error) => {
                    // Logging is a no-op before the desktop process installs a
                    // subscriber, which is why the value is returned as well.
                    tracing::warn!(soft, hard, %error, "failed to raise fd limit");
                    Some(soft)
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "failed to read fd limit");
            None
        }
    }
}

#[cfg(not(unix))]
pub fn raise_fd_limit() -> Option<u64> {
    None
}

/// Gives this process, and every session it spawns, a usable `TMPDIR`.
///
/// A launch from an environment that lost its value (`TMPDIR=` set but empty)
/// passes the empty value on to every agent. `std::env::temp_dir()` then
/// returns an empty path, and tests and tools write their temp files into the
/// session's working tree, where they get committed. Called before any thread
/// starts, like `raise_fd_limit`.
#[cfg(unix)]
pub fn repair_temp_dir() {
    if let Some(dir) = replacement_temp_dir(std::env::var_os("TMPDIR"), user_temp_dir) {
        std::env::set_var("TMPDIR", dir);
    }
}

#[cfg(not(unix))]
pub fn repair_temp_dir() {}

/// The directory to use instead of `current`, or `None` when `current` is an
/// existing absolute directory. An unset value is left alone: the platform's
/// own default applies.
#[cfg(unix)]
fn replacement_temp_dir(
    current: Option<std::ffi::OsString>,
    fallback: impl FnOnce() -> std::path::PathBuf,
) -> Option<std::path::PathBuf> {
    let current = std::path::PathBuf::from(current?);
    (!(current.is_absolute() && current.is_dir())).then(fallback)
}

/// The per-user temp directory the system assigns (`/var/folders/...` on
/// macOS), `/tmp` elsewhere.
#[cfg(unix)]
fn user_temp_dir() -> std::path::PathBuf {
    #[cfg(target_os = "macos")]
    {
        let mut buffer = vec![0u8; 1024];
        // SAFETY: the buffer outlives the call and its length is passed with it.
        let written = unsafe {
            libc::confstr(
                libc::_CS_DARWIN_USER_TEMP_DIR,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if written > 1 && written <= buffer.len() {
            buffer.truncate(written - 1);
            use std::os::unix::ffi::OsStringExt as _;
            let dir = std::path::PathBuf::from(std::ffi::OsString::from_vec(buffer));
            if dir.is_dir() {
                return dir;
            }
        }
    }
    std::path::PathBuf::from("/tmp")
}

/// Prepend the directory holding the bundled `chro` CLI (provided by the desktop
/// shell via `CHRO_CLI_DIR`) to this process's `PATH`. Executors derive the
/// environment they hand to spawned agents from this `PATH`, so the prepend lets
/// an agent invoke `chro session ...` by bare name instead of hitting "command
/// not found". No-op when the variable is unset (standalone or dev launches) or the
/// directory is already first on `PATH`.
fn expose_cli_on_path() {
    let Some(cli_dir) = std::env::var_os("CHRO_CLI_DIR") else {
        return;
    };
    if let Some(updated) = prepend_path_entry(std::env::var_os("PATH"), &cli_dir) {
        std::env::set_var("PATH", updated);
    }
}

fn dev_events_dir(override_dir: Option<std::ffi::OsString>) -> std::path::PathBuf {
    override_dir
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config::asset_dir().join("dev-events"))
}

/// Build a `PATH` value with `dir` moved to the front, or `None` when `dir` is
/// empty or already the first entry. Deduplicates so repeated launches do not
/// grow `PATH`.
fn prepend_path_entry(
    current: Option<std::ffi::OsString>,
    dir: &std::ffi::OsStr,
) -> Option<std::ffi::OsString> {
    if dir.is_empty() {
        return None;
    }
    let dir_path = std::path::PathBuf::from(dir);
    let existing: Vec<std::path::PathBuf> = current
        .as_ref()
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    if existing.first() == Some(&dir_path) {
        return None;
    }
    let mut entries = vec![dir_path.clone()];
    entries.extend(existing.into_iter().filter(|p| *p != dir_path));
    std::env::join_paths(entries).ok()
}

/// Merge the user's login-shell `PATH` (Homebrew, NVM, Bun, rbenv, cargo, ...)
/// into this process's `PATH` once at startup.
///
/// A GUI-launched desktop app only inherits the OS default `PATH`, not the
/// entries a user's `.zshrc`/`.bashrc` adds. Executors derive the environment
/// they hand to spawned agents (and, transitively, to every shell command an
/// agent runs) from this process's `PATH`, so without this call any tool an
/// agent invokes that isn't on the OS default `PATH` — e.g. a `bun`-based git
/// hook — fails with "command not found" even though it's installed.
///
/// [`executors::cli_resolver::resolve_cli`] also triggers this refresh, but
/// only as a fallback when a *manifest-tracked* binary (claude, codex, pi,
/// git, ...) can't be found through its candidate list. That doesn't help
/// arbitrary tools an agent's shell commands rely on, so this unconditional
/// startup call ensures the general `PATH` is current before any agent runs.
async fn refresh_login_shell_path() {
    if executors::shell::refresh_login_shell_path().await {
        info!("refreshed PATH from login shell");
    }
}

pub async fn run(args: ServerArgs) -> anyhow::Result<()> {
    let record_startup = analytics::dev::should_enable();
    let entered =
        record_startup.then(|| analytics::dev::DevEvent::backend_startup("server_entered"));
    if args.db_path.is_none() {
        settings::migrate_legacy_server_data()?;
    }
    let log_db_path = args
        .db_path
        .clone()
        .unwrap_or_else(settings::server_database_path);

    // Claim the network address and the database before bootstrapping the
    // runtime. Startup cleanup changes stale Running rows to Failed, so a
    // second server must not reach it and corrupt work owned by the first one.
    // Desktop sidecars may deliberately choose another free port, hence the
    // per-database advisory lock in addition to binding first.
    let listener = tokio::net::TcpListener::bind(format!("{}:{}", args.host, args.port)).await?;
    let actual_port = listener.local_addr()?.port();
    let listen_url = format!("http://{}:{}", args.host, actual_port);

    if let Some(parent) = log_db_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create database directory {}", parent.display()))?;
    }
    let lock_path = log_db_path.with_extension("sqlite.chro-server.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("failed to open database lock {}", lock_path.display()))?;
    let mut database_lock = FileRwLock::new(lock_file);
    let _database_guard = database_lock.try_write().map_err(|error| {
        anyhow!(
            "database {} is already owned by another chro-server: {error}",
            log_db_path.display()
        )
    })?;

    // Who this server is to its clients. Agents inherit the runtime file's
    // path, so `chro` inside a session reaches this server even when another
    // one runs on the machine. Set before the runtime can start any agent.
    let identity = runtime_identity::RuntimeIdentity::new(&log_db_path, listen_url.clone())?;
    std::env::set_var(runtime_identity::RUNTIME_FILE_ENV, &identity.file);
    // Never inherit a prior server's marker, even when using the same database.
    std::env::set_var(runtime_identity::SERVER_INSTANCE_ENV, &identity.runtime_id);
    operator::set_identity(&identity);

    server_log::init(&identity).context("failed to open server log")?;
    info!(path = %log_db_path.display(), "using sqlite");
    let _ = raise_fd_limit();
    perf::set_perf_enabled(args.perf);

    analytics::dev::init(analytics::dev::Config {
        dir: dev_events_dir(std::env::var_os(DEV_EVENTS_DIR_ENV)),
        enabled: record_startup,
    });
    analytics::dev::record_all(entered);

    // The login shell runs beside the database bootstrap instead of before
    // it. Nothing that can start a process runs until it has finished: see
    // `startup_gate`, which the rest of startup opens once `PATH` is merged.
    expose_cli_on_path();
    let login_path = tokio::spawn(async {
        analytics::dev::record_startup("login_path_started");
        refresh_login_shell_path().await;
        analytics::dev::record_startup("login_path_finished");
    });
    // The route table needs no state; build it beside the bootstrap.
    let api_routes = tokio::task::spawn_blocking(routes::protected_routes);

    // Indexing the web bundle reads and hashes every file; it runs beside
    // the bootstrap and is awaited when the router is assembled.
    let web_bundle = tokio::task::spawn_blocking(routes::frontend::WebBundle::load);

    analytics::dev::record_startup("runtime_bootstrap_started");
    let runtime = LocalRuntime::bootstrap(RuntimeOptions {
        db_path: args.db_path.clone(),
        chats_dir: args.chats_dir(settings::user_chats_dir),
    })
    .await
    .context("failed to init runtime")?;
    analytics::dev::record_startup("runtime_bootstrap_finished");
    runtime.start_session_process_sweeper(&identity.file, &identity.runtime_id);
    // A parity fixture's run waiting for an approval has no agent; hold it
    // open so the sweep below keeps it.
    #[cfg(feature = "parity-fixture")]
    routes::rpc::hold_fixture_runs(&runtime)
        .await
        .context("failed to hold fixture runs")?;
    analytics::dev::record_startup("orphan_cleanup_started");
    runtime
        .cleanup_orphan_executions()
        .await
        .context("failed to cleanup executions")?;
    analytics::dev::record_startup("orphan_cleanup_finished");
    // Builds sharing this database each created their own chats-root
    // "General" project before identity was persisted; flag them all so their
    // chats stay in the Chats section regardless of which build is running.
    analytics::dev::record_startup("legacy_general_adoption_started");
    db::models::ProjectRecord::adopt_legacy_general_projects(runtime.db().pool())
        .await
        .context("failed to adopt legacy general projects")?;
    analytics::dev::record_startup("legacy_general_adoption_finished");
    runtime.start_automations();
    let state = AppState::new(runtime.clone(), identity.clone());

    let (startup_opener, startup_gate) = startup_gate::StartupGate::closed();
    let mobile_startup = state.begin_mobile_startup();
    // Startup work that writes to disk (the executor profile, the phone
    // registry) runs once serving has begun, so it never competes with the
    // path to the first response.
    let (serving_started, serving) = tokio::sync::oneshot::channel::<()>();
    {
        let state = state.clone();
        let db_path = log_db_path.clone();
        let mobile_port = mobile::listener::PortChoice::from_arg(args.mobile_port);
        tokio::spawn(async move {
            let _mobile_startup = mobile_startup;
            if let Err(error) = login_path.await {
                tracing::warn!(%error, "login-shell PATH refresh task failed");
            }
            // An error means startup failed before serving; nothing waits.
            let _ = serving.await;
            if let Err(error) = state.runtime().apply_recommended_executor_profile().await {
                tracing::warn!(%error, "could not apply the recommended executor profile");
            }
            startup_opener.open();
            analytics::dev::record_startup("startup_gate_opened");
            // Paired phones get their own listener, key and registry per
            // database. Phone requests reach agents without the desktop
            // router, so the listener starts only after the gate. Without
            // it the server still serves the desktop; `/rpc/mobile/*` then
            // reports that pairing is unavailable.
            analytics::dev::record_startup("mobile_hub_started");
            if let Err(error) = mobile::MobileHub::serve(state.clone(), &db_path, mobile_port).await
            {
                tracing::error!(error = %format!("{error:#}"), "phone pairing is unavailable");
            }
            analytics::dev::record_startup("mobile_hub_finished");
        });
    }

    analytics::dev::record_startup("http_router_build_started");
    let allowed_origins = cors::AllowedOrigins::load(actual_port)?;
    info!(origins = ?allowed_origins.values(), "configured CORS allowlist");
    let access_token = auth::AccessToken::load(&identity.owner_token)?;

    let browser_sessions = access_token.browser.clone();
    let browser_origin = access_token.public_origin.clone();

    // The operator API admits each call itself, from the owner token or the
    // session token of one turn, so it sits outside the sidecar bearer: an
    // agent never holds the app's own credential.
    let operator_api = operator::router(state.clone()).with_state(state.clone());
    let mut protected = api_routes
        .await
        .context("route table construction failed")?
        .with_state(state.clone());
    let notifier = IdleNotifier::configured(|key| std::env::var(key).ok());
    let guest = (state.agent_sign_ins.enabled() || notifier.is_some()).then(GuestActivity::new);
    if let Some(activity) = &guest {
        protected = protected
            .layer(middleware::from_fn(track_guest_work))
            .layer(axum::Extension(activity.clone()));
    }
    let mut app = protected
        .fallback(routes::frontend::serve_fallback)
        .layer(axum::Extension(
            web_bundle.await.context("web bundle indexing failed")?,
        ))
        // Apply the security boundary after installing the fallback so unknown
        // paths and embedded assets cannot bypass the sidecar bearer. Origin
        // rejection stays outermost; CORS then decorates allowed responses,
        // including authentication failures, for legitimate browser clients.
        .layer(middleware::from_fn_with_state(
            (access_token, state.clone()),
            auth::enforce,
        ))
        .merge(operator_api)
        .layer(middleware::from_fn_with_state(
            startup_gate,
            startup_gate::hold_until_open,
        ))
        .layer(allowed_origins.layer())
        .layer(middleware::from_fn_with_state(
            allowed_origins.clone(),
            cors::enforce_allowed_origin,
        ))
        .layer(TraceLayer::new_for_http())
        .layer(middleware::from_fn(routes::rpc::dev_events_recorder));

    if args.perf {
        info!("perf recording enabled - logging to log/performance/");
        perf::init_writer();
        app = app.layer(middleware::from_fn(perf::latency_recorder));
    }

    analytics::dev::record_startup("http_router_build_finished");
    let publish = identity.clone();
    tokio::task::spawn_blocking(move || publish.publish())
        .await
        .context("runtime file task failed")?
        .with_context(|| format!("failed to write runtime file {}", identity.file.display()))?;
    analytics::dev::record_startup("runtime_file_published");
    info!(port = actual_port, runtime_file = %identity.file.display(), "listening on {}", listen_url);

    if !args.no_open {
        let url = format!(
            "{}/auth/handoff?token={}",
            browser_origin.as_deref().unwrap_or(&listen_url),
            browser_sessions.mint()
        );
        tokio::spawn(async move {
            if let Err(e) = open::that(&url) {
                tracing::warn!("failed to open browser: {e}; open {url} manually");
            }
        });
    }

    let parent_pid = parent_watch::owner_pid_from_env();
    if let Some(pid) = parent_pid {
        info!(
            owner_pid = pid,
            "watching owner process; will shut down if it exits"
        );
    }
    let closing = tokio_util::sync::CancellationToken::new();
    let deadline = closing.clone();
    let previews = state.previews.clone();
    let guest_state = state.clone();
    let monitor = async move {
        if let Some(activity) = guest {
            activity.monitor(guest_state, notifier).await;
        }
        std::future::pending::<()>().await
    };
    let shutdown = async move {
        tokio::select! {
            _ = monitor => unreachable!(),
            _ = state.wait_for_drain() => info!("backend idle, shutting down"),
            _ = shutdown_signal() => info!("received shutdown signal"),
            _ = parent_watch::parent_lost(parent_pid) => {
                info!(parent_pid = ?parent_pid, "owner process exited; shutting down chro-server");
            }
        }
        closing.cancel();
    };
    analytics::dev::record_startup("http_serving_started");
    let _ = serving_started.send(());
    let server = axum::serve(listener, app.into_make_service()).with_graceful_shutdown(shutdown);
    // Let the initiating request flush its response. A long-polling client
    // must not hold the database lock indefinitely after all turns settle.
    let served = tokio::select! {
        result = server => result,
        _ = async {
            deadline.cancelled().await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        } => {
            tracing::warn!("closing remaining HTTP requests during shutdown");
            Ok(())
        }
    };
    previews.shutdown();
    identity.retire();
    runtime.db().pool().close().await;
    served?;

    Ok(())
}

#[cfg(all(test, unix))]
mod temp_dir_tests {
    use super::{replacement_temp_dir, user_temp_dir};
    use std::path::PathBuf;

    fn fallback() -> PathBuf {
        PathBuf::from("/fallback")
    }

    #[test]
    fn an_empty_relative_or_missing_temp_dir_is_replaced() {
        for broken in ["", "relative/tmp", "/no/such/chro/temp/dir"] {
            assert_eq!(
                replacement_temp_dir(Some(broken.into()), fallback),
                Some(PathBuf::from("/fallback")),
                "{broken:?}"
            );
        }
    }

    #[test]
    fn a_usable_or_unset_temp_dir_is_kept() {
        let usable = std::env::current_dir().unwrap();
        assert_eq!(replacement_temp_dir(Some(usable.into()), fallback), None);
        assert_eq!(replacement_temp_dir(None, fallback), None);
    }

    #[test]
    fn the_user_temp_dir_is_an_absolute_directory() {
        let dir = user_temp_dir();
        assert!(dir.is_absolute() && dir.is_dir(), "{}", dir.display());
    }
}

#[cfg(test)]
mod cli_path_tests {
    use super::{dev_events_dir, prepend_path_entry};
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;

    fn join(parts: &[&str]) -> OsString {
        std::env::join_paths(parts.iter().map(PathBuf::from)).unwrap()
    }

    fn split(value: &OsStr) -> Vec<PathBuf> {
        std::env::split_paths(value).collect()
    }

    #[test]
    fn prepends_cli_dir_to_front() {
        let out =
            prepend_path_entry(Some(join(&["/usr/bin", "/bin"])), OsStr::new("/opt/chro")).unwrap();
        assert_eq!(
            split(&out),
            vec![
                PathBuf::from("/opt/chro"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ]
        );
    }

    #[test]
    fn moves_existing_entry_to_front_without_duplicating() {
        let out = prepend_path_entry(
            Some(join(&["/usr/bin", "/opt/chro", "/bin"])),
            OsStr::new("/opt/chro"),
        )
        .unwrap();
        assert_eq!(
            split(&out),
            vec![
                PathBuf::from("/opt/chro"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ]
        );
    }

    #[test]
    fn is_noop_when_already_first() {
        assert!(prepend_path_entry(
            Some(join(&["/opt/chro", "/usr/bin"])),
            OsStr::new("/opt/chro")
        )
        .is_none());
    }

    #[test]
    fn is_noop_when_dir_is_empty() {
        assert!(prepend_path_entry(Some(join(&["/usr/bin"])), OsStr::new("")).is_none());
    }

    #[test]
    fn sets_sole_entry_when_path_is_unset() {
        let out = prepend_path_entry(None, OsStr::new("/opt/chro")).unwrap();
        assert_eq!(split(&out), vec![PathBuf::from("/opt/chro")]);
    }

    #[test]
    fn local_event_directory_honors_the_desktop_override() {
        assert_eq!(
            dev_events_dir(Some(OsString::from("/tmp/chro/dev-events/backend"))),
            PathBuf::from("/tmp/chro/dev-events/backend")
        );
    }
}
