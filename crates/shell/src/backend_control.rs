//! The resident backend a window attaches to, as shared UI sees it.
//!
//! - The `/v1/backend` wire views (`GET` status, `POST …/drain`,
//!   `POST …/stop`, `GET …/logs`), read with serde defaults so an older or
//!   newer server still parses.
//! - [`BackendHost`]: the host hook that reads and controls the backend and
//!   keeps the preferences that decide what quitting does. The host installs
//!   one with [`crate::shell::host::ShellHost::install_backend`]; until it
//!   does, every window reads an [`InMemoryBackend`] that reports no resident
//!   backend, so quitting and the window behave exactly as before.
//! - The decisions the surfaces share: what ⌘Q does, whether the update wait
//!   shows, and how elapsed times, versions and locations read.

use std::cell::RefCell;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use ui_core::host::{Clock, HostError, HostFuture};
use ui_core::i18n::{Locale, TranslationKey as T};

// ---------------------------------------------------------------------------
// Wire views
// ---------------------------------------------------------------------------

/// `GET /v1/backend`: the backend process the window is attached to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackendStatus {
    /// `running`, `draining` or `stopped`; other values are shown as sent.
    pub status: String,
    pub version: String,
    pub contract_rev: String,
    pub runtime_id: String,
    pub pid: u32,
    pub url: String,
    pub started_at: Option<String>,
    pub uptime_seconds: u64,
    pub running_turns: u32,
    pub draining: bool,
    pub connected_clients: u32,
    /// Names of the attached clients, when the backend reports them; the
    /// count alone is shown otherwise.
    pub clients: Vec<String>,
    pub db_path: String,
    pub log_path: String,
    /// Size at which the log file rotates, in bytes; 0 when not reported.
    pub log_max_bytes: u64,
    /// How many rotated log files are kept; 0 when not reported.
    pub log_files: u32,
}

/// `POST /v1/backend/drain`: the backend restarts the moment its running
/// turns reach zero.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackendDrain {
    pub status: String,
    pub running_turns: u32,
    pub draining: bool,
}

/// `POST /v1/backend/stop`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackendStop {
    pub status: String,
    pub interrupted_turns: u32,
}

/// `GET /v1/backend/logs`: the tail of the server log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackendLogs {
    pub log_path: String,
    pub lines: Vec<String>,
}

/// What the status names the backend's phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendPhase {
    Running,
    Draining,
    Stopped,
    /// A phase this client does not know; the raw value is shown.
    Other,
}

impl BackendStatus {
    pub fn phase(&self) -> BackendPhase {
        match self.status.as_str() {
            _ if self.draining => BackendPhase::Draining,
            "running" | "ok" => BackendPhase::Running,
            "draining" => BackendPhase::Draining,
            "stopped" => BackendPhase::Stopped,
            _ => BackendPhase::Other,
        }
    }

    /// The backend runs on this computer (a loopback URL).
    pub fn is_local(&self) -> bool {
        host_of(&self.url).is_none_or(is_loopback)
    }

    /// The host part of the URL, for a backend on another machine.
    pub fn remote_host(&self) -> Option<&str> {
        host_of(&self.url).filter(|host| !is_loopback(host))
    }
}

/// The host of an `http(s)://host[:port][/…]` URL.
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    (!host.is_empty()).then_some(host)
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1") || host.starts_with("127.")
}

// ---------------------------------------------------------------------------
// Preferences
// ---------------------------------------------------------------------------

pub use settings::QuitBehavior;

/// How the window reaches a backend on another machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteRoute {
    #[default]
    Tailscale,
    SshTunnel,
}

/// A backend on another machine. Its token lives in the host's keychain and
/// is never part of the preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteEndpoint {
    pub url: String,
    pub route: RemoteRoute,
}

/// Where the backend that runs sessions lives.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum RunLocation {
    /// In the background on this computer.
    #[default]
    ThisMac,
    Remote(RemoteEndpoint),
}

/// The desktop preferences the background settings show: where sessions
/// run, what ⌘Q does, and how the app stays around in the background.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackendPreferences {
    pub location: RunLocation,
    pub quit_behavior: QuitBehavior,
    pub start_at_login: bool,
    /// Keep the menu bar icon, the way back to running sessions once every
    /// window is closed.
    pub show_in_menu_bar: bool,
    /// Hold off idle sleep while a session runs on this computer.
    pub prevent_sleep: bool,
}

impl Default for BackendPreferences {
    fn default() -> Self {
        Self {
            location: RunLocation::ThisMac,
            quit_behavior: QuitBehavior::AskWhileRunning,
            start_at_login: false,
            show_in_menu_bar: true,
            prevent_sleep: true,
        }
    }
}

impl BackendPreferences {
    /// Idle sleep is held off now: the preference is on and `running_turns`
    /// run on this computer.
    pub fn holds_off_sleep(&self, running_turns: usize) -> bool {
        self.prevent_sleep && running_turns > 0 && self.location == RunLocation::ThisMac
    }
}

/// A running session, as the quit sheet and the menu bar list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningSession {
    pub task_id: String,
    pub title: String,
    pub elapsed_seconds: u64,
}

/// What a check of a remote backend found before switching to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteCheck {
    /// Round trip of the health request; `None` when it did not answer.
    pub latency_ms: Option<u32>,
    pub authenticated: bool,
    pub version: String,
    pub compatible: bool,
}

impl RemoteCheck {
    /// Every check passed, so the window may switch to the host.
    pub fn passed(&self) -> bool {
        self.latency_ms.is_some() && self.authenticated && self.compatible
    }
}

// ---------------------------------------------------------------------------
// Host hook
// ---------------------------------------------------------------------------

/// How much of the app a quit ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitScope {
    /// Close the UI; the resident backend keeps running.
    Ui,
    /// Close the UI and stop the backend with every running turn.
    UiAndBackend,
}

/// Reads and controls the backend the window is attached to. Every method
/// maps to one `/v1/backend` route or one host action; none blocks.
pub trait BackendHost {
    /// `GET /v1/backend`; `None` when the host runs no resident backend (the
    /// backend lives and dies with the app).
    fn status(&self) -> HostFuture<Option<BackendStatus>>;
    /// `POST /v1/backend/drain`: restart once running turns reach zero.
    fn drain(&self) -> HostFuture<BackendDrain>;
    /// `POST /v1/backend/stop`: interrupt running turns and stop.
    fn stop(&self) -> HostFuture<BackendStop>;
    /// Interrupt running turns and start the backend again now (also starts
    /// a stopped backend).
    fn restart_now(&self) -> HostFuture<BackendStop>;
    /// `GET /v1/backend/logs`.
    fn logs(&self) -> HostFuture<BackendLogs>;
    /// Show the log file in the platform file manager.
    fn reveal_logs(&self) -> HostFuture<()>;
    fn preferences(&self) -> BackendPreferences;
    fn set_preferences(&self, preferences: BackendPreferences) -> HostFuture<()>;
    /// Check reachability, the token and contract compatibility of a remote
    /// backend without switching to it.
    fn verify_remote(&self, endpoint: RemoteEndpoint, token: String) -> HostFuture<RemoteCheck>;
    /// Attach to the backend at `location` (a token comes with a remote one).
    fn switch_location(&self, location: RunLocation, token: Option<String>) -> HostFuture<()>;
    /// Called right before the app quits, with what the quit should end.
    fn prepare_quit(&self, scope: QuitScope) -> HostFuture<()>;
}

// ---------------------------------------------------------------------------
// Shared decisions
// ---------------------------------------------------------------------------

/// What a quit request does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitPlan {
    /// Not the shell's to decide: the host quits as it always has.
    Default,
    /// Quit now, ending `scope`.
    Quit(QuitScope),
    /// Ask first: sessions run and the user has not opted out of asking.
    Confirm,
}

/// What ⌘Q (or ⌥⌘Q with `stop_all`) does, given the preferences, whether a
/// resident backend is attached and how many sessions run.
pub fn plan_quit(
    preferences: &BackendPreferences,
    resident: bool,
    running: usize,
    stop_all: bool,
) -> QuitPlan {
    if !resident {
        return QuitPlan::Default;
    }
    match preferences.quit_behavior {
        _ if stop_all => QuitPlan::Quit(QuitScope::UiAndBackend),
        QuitBehavior::StopAll => QuitPlan::Quit(QuitScope::UiAndBackend),
        QuitBehavior::AskWhileRunning if running > 0 => QuitPlan::Confirm,
        QuitBehavior::AskWhileRunning | QuitBehavior::KeepRunning => QuitPlan::Quit(QuitScope::Ui),
    }
}

/// The quiet line the window shows while the backend waits for running
/// turns to finish before it restarts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainNotice {
    pub running: u32,
    /// The version the backend moves to, when the restart is an update (the
    /// UI already runs it and the backend does not).
    pub target_version: Option<String>,
}

pub fn drain_notice(status: &BackendStatus, app_version: &str) -> Option<DrainNotice> {
    if status.phase() != BackendPhase::Draining || status.running_turns == 0 {
        return None;
    }
    Some(DrainNotice {
        running: status.running_turns,
        target_version: (!same_version(&status.version, app_version))
            .then(|| normalize_version(app_version).to_owned()),
    })
}

/// How the backend's version relates to the app's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionRelation {
    SameAsApp,
    /// A different version that speaks this client's contract.
    Compatible,
    Incompatible,
}

pub fn version_relation(status: &BackendStatus, app_version: &str) -> VersionRelation {
    if same_version(&status.version, app_version) {
        VersionRelation::SameAsApp
    } else if status.contract_rev.is_empty() || status.contract_rev == server_contract::CONTRACT_REV
    {
        VersionRelation::Compatible
    } else {
        VersionRelation::Incompatible
    }
}

pub fn same_version(left: &str, right: &str) -> bool {
    normalize_version(left) == normalize_version(right)
}

pub fn normalize_version(version: &str) -> &str {
    let version = version.trim();
    version.strip_prefix(['v', 'V']).unwrap_or(version)
}

/// `v0.1.81`.
pub fn version_label(version: &str) -> String {
    format!("v{}", normalize_version(version))
}

/// `14 分` / `14 min`: how long a running session has been running.
pub fn elapsed_label(seconds: u64, locale: Locale) -> String {
    if seconds < 60 {
        return locale.original_text(T::BackendElapsedNow).to_owned();
    }
    let (count, key) = if seconds < 3_600 {
        (seconds / 60, T::BackendElapsedMinutes)
    } else {
        (seconds / 3_600, T::BackendElapsedHours)
    };
    locale
        .original_text(key)
        .replace("{count}", &count.to_string())
}

/// The version before `version` (`0.1.82` → `0.1.81`), for the preview of a
/// backend the UI has already updated past.
fn previous_patch(version: &str) -> String {
    let mut parts = normalize_version(version)
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect::<Vec<_>>();
    parts.resize(3, 0);
    parts[2] = parts[2].saturating_sub(1);
    format!("{}.{}.{}", parts[0], parts[1], parts[2])
}

// ---------------------------------------------------------------------------
// In-memory host
// ---------------------------------------------------------------------------

/// Fixed data the in-memory host can show while no resident backend is
/// attached, so every surface can be seen and operated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PreviewScenario {
    /// A backend resident on this Mac, running three turns.
    Resident,
    /// The UI has updated; the previous backend waits for two turns.
    AfterUpdate,
}

impl PreviewScenario {
    pub const ALL: [Self; 2] = [Self::Resident, Self::AfterUpdate];
}

struct MemoryState {
    /// `None` reports no resident backend.
    status: Option<BackendStatus>,
    /// When the backend started, in wall-clock milliseconds; uptime counts
    /// from here.
    started_millis: i64,
    preferences: BackendPreferences,
    /// The last quit the shell prepared.
    prepared_quit: Option<QuitScope>,
}

/// A [`BackendHost`] over state held in memory. [`InMemoryBackend::unattached`]
/// is the default every window reads until the host installs its own:
/// it reports no resident backend and keeps preferences for the process.
/// [`InMemoryBackend::preview`] runs one of the [`PreviewScenario`]s; its
/// operations change the state as the real backend would.
pub struct InMemoryBackend {
    state: RefCell<MemoryState>,
    clock: Rc<dyn Clock>,
    app_version: String,
}

const PREVIEW_PORT_URL: &str = "http://127.0.0.1:4310";
const PREVIEW_PID: u32 = 48_211;
const PREVIEW_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
const PREVIEW_LOG_FILES: u32 = 5;

impl InMemoryBackend {
    pub fn unattached(clock: Rc<dyn Clock>, app_version: &str) -> Self {
        Self {
            state: RefCell::new(MemoryState {
                status: None,
                started_millis: clock.unix_millis(),
                preferences: BackendPreferences::default(),
                prepared_quit: None,
            }),
            clock,
            app_version: normalize_version(app_version).to_owned(),
        }
    }

    pub fn preview(scenario: PreviewScenario, clock: Rc<dyn Clock>, app_version: &str) -> Self {
        let backend = Self::unattached(clock, app_version);
        let (version, running, draining, uptime) = match scenario {
            PreviewScenario::Resident => (
                backend.app_version.clone(),
                3,
                false,
                3 * 86_400 + 4 * 3_600,
            ),
            PreviewScenario::AfterUpdate => (
                previous_patch(&backend.app_version),
                2,
                true,
                3 * 86_400 + 4 * 3_600,
            ),
        };
        {
            let mut state = backend.state.borrow_mut();
            state.started_millis = backend.clock.unix_millis() - uptime * 1_000;
            state.status = Some(BackendStatus {
                status: if draining { "draining" } else { "running" }.into(),
                version,
                contract_rev: server_contract::CONTRACT_REV.into(),
                runtime_id: "preview".into(),
                pid: PREVIEW_PID,
                url: PREVIEW_PORT_URL.into(),
                running_turns: running,
                draining,
                connected_clients: 3,
                clients: vec!["Chro.app".into(), "chro CLI".into(), "iPhone 15 Pro".into()],
                db_path: "db.sqlite".into(),
                log_path: "logs/server.log".into(),
                log_max_bytes: PREVIEW_LOG_MAX_BYTES,
                log_files: PREVIEW_LOG_FILES,
                ..BackendStatus::default()
            });
        }
        backend
    }

    /// The scope the shell last prepared a quit for.
    pub fn prepared_quit(&self) -> Option<QuitScope> {
        self.state.borrow().prepared_quit
    }

    fn snapshot(&self) -> Option<BackendStatus> {
        let state = self.state.borrow();
        let mut status = state.status.clone()?;
        if status.phase() != BackendPhase::Stopped {
            let elapsed = self
                .clock
                .unix_millis()
                .saturating_sub(state.started_millis);
            status.uptime_seconds = u64::try_from(elapsed / 1_000).unwrap_or(0);
        }
        Some(status)
    }

    fn attached<R>(
        &self,
        apply: impl FnOnce(&mut MemoryState, &mut BackendStatus) -> R,
    ) -> Result<R, HostError> {
        let mut state = self.state.borrow_mut();
        let mut status = state.status.take().ok_or(HostError::Unsupported)?;
        let result = apply(&mut state, &mut status);
        state.status = Some(status);
        Ok(result)
    }

    /// Start the backend again at the app's version.
    fn restarted(
        state: &mut MemoryState,
        status: &mut BackendStatus,
        now: i64,
        version: &str,
    ) -> u32 {
        let interrupted = status.running_turns;
        status.status = "running".into();
        status.version = version.to_owned();
        status.contract_rev = server_contract::CONTRACT_REV.into();
        status.running_turns = 0;
        status.draining = false;
        status.pid = status.pid.wrapping_add(1).max(1);
        state.started_millis = now;
        interrupted
    }
}

fn ready<T: 'static>(value: Result<T, HostError>) -> HostFuture<T> {
    Box::pin(std::future::ready(value))
}

impl BackendHost for InMemoryBackend {
    fn status(&self) -> HostFuture<Option<BackendStatus>> {
        ready(Ok(self.snapshot()))
    }

    fn drain(&self) -> HostFuture<BackendDrain> {
        let now = self.clock.unix_millis();
        let version = self.app_version.clone();
        ready(self.attached(|state, status| {
            if status.running_turns == 0 {
                Self::restarted(state, status, now, &version);
            } else {
                status.status = "draining".into();
                status.draining = true;
            }
            BackendDrain {
                status: status.status.clone(),
                running_turns: status.running_turns,
                draining: status.draining,
            }
        }))
    }

    fn stop(&self) -> HostFuture<BackendStop> {
        ready(self.attached(|_, status| {
            let interrupted = status.running_turns;
            status.status = "stopped".into();
            status.running_turns = 0;
            status.draining = false;
            status.connected_clients = 0;
            status.clients.clear();
            status.uptime_seconds = 0;
            BackendStop {
                status: status.status.clone(),
                interrupted_turns: interrupted,
            }
        }))
    }

    fn restart_now(&self) -> HostFuture<BackendStop> {
        let now = self.clock.unix_millis();
        let version = self.app_version.clone();
        ready(self.attached(|state, status| {
            let interrupted = Self::restarted(state, status, now, &version);
            if status.clients.is_empty() {
                status.clients = vec!["Chro.app".into()];
                status.connected_clients = 1;
            }
            BackendStop {
                status: status.status.clone(),
                interrupted_turns: interrupted,
            }
        }))
    }

    fn logs(&self) -> HostFuture<BackendLogs> {
        ready(self.attached(|_, status| BackendLogs {
            log_path: status.log_path.clone(),
            lines: vec![
                format!("INFO chro_server: listening url={}", status.url),
                format!(
                    "INFO chro_server: attached clients={}",
                    status.connected_clients
                ),
                format!(
                    "INFO chro_server: running turns={} draining={}",
                    status.running_turns, status.draining
                ),
            ],
        }))
    }

    fn reveal_logs(&self) -> HostFuture<()> {
        ready(self.attached(|_, _| ()))
    }

    fn preferences(&self) -> BackendPreferences {
        self.state.borrow().preferences.clone()
    }

    fn set_preferences(&self, preferences: BackendPreferences) -> HostFuture<()> {
        self.state.borrow_mut().preferences = preferences;
        ready(Ok(()))
    }

    fn verify_remote(&self, endpoint: RemoteEndpoint, token: String) -> HostFuture<RemoteCheck> {
        if host_of(endpoint.url.trim()).is_none() {
            return ready(Err(HostError::InvalidInput(
                "enter an http:// or https:// address".into(),
            )));
        }
        let attached = self.state.borrow().status.is_some();
        ready(Ok(RemoteCheck {
            latency_ms: attached.then_some(24),
            authenticated: attached && !token.trim().is_empty(),
            version: self.app_version.clone(),
            compatible: attached,
        }))
    }

    fn switch_location(&self, location: RunLocation, _token: Option<String>) -> HostFuture<()> {
        let now = self.clock.unix_millis();
        ready(self.attached(|state, status| {
            match &location {
                RunLocation::ThisMac => {
                    status.url = PREVIEW_PORT_URL.into();
                    status.pid = PREVIEW_PID;
                    status.log_path = "logs/server.log".into();
                    status.clients =
                        vec!["Chro.app".into(), "chro CLI".into(), "iPhone 15 Pro".into()];
                    state.started_millis = now - (3 * 86_400 + 4 * 3_600) * 1_000;
                }
                RunLocation::Remote(endpoint) => {
                    let host = host_of(endpoint.url.trim()).unwrap_or_default().to_owned();
                    status.url = endpoint.url.trim().to_owned();
                    status.pid = 0;
                    status.log_path = format!("{host}:~/.local/share/chro/logs/server.log");
                    status.clients = vec!["Chro.app".into(), "iPhone 15 Pro".into()];
                    state.started_millis = now - (12 * 86_400 + 6 * 3_600) * 1_000;
                }
            }
            status.connected_clients = u32::try_from(status.clients.len()).unwrap_or(u32::MAX);
            status.log_max_bytes = 0;
            status.log_files = 0;
            if matches!(location, RunLocation::ThisMac) {
                status.log_max_bytes = PREVIEW_LOG_MAX_BYTES;
                status.log_files = PREVIEW_LOG_FILES;
            }
            state.preferences.location = location;
        }))
    }

    fn prepare_quit(&self, scope: QuitScope) -> HostFuture<()> {
        self.state.borrow_mut().prepared_quit = Some(scope);
        ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    struct FixedClock(std::cell::Cell<i64>);

    impl Clock for FixedClock {
        fn monotonic(&self) -> ui_core::host::Tick {
            ui_core::host::Tick(0)
        }
        fn unix_millis(&self) -> i64 {
            self.0.get()
        }
        fn sleep_until(&self, _deadline: ui_core::host::Tick) -> HostFuture<()> {
            ready(Ok(()))
        }
        fn environment(&self) -> ui_core::host::Environment {
            ui_core::host::Environment {
                locale: "en-US".into(),
                timezone: "UTC".into(),
                reduced_motion: false,
                platform: ui_core::host::Platform::Mac,
            }
        }
        fn timezone_name(&self, _iana: String, _locale: String) -> HostFuture<Option<String>> {
            ready(Ok(None))
        }
    }

    fn clock() -> Rc<FixedClock> {
        Rc::new(FixedClock(std::cell::Cell::new(1_800_000_000_000)))
    }

    #[test]
    fn status_reads_the_contract_view_and_tolerates_missing_and_extra_fields() {
        let full: BackendStatus = serde_json::from_value(serde_json::json!({
            "status": "running",
            "version": "0.1.81",
            "contract_rev": "r1",
            "runtime_id": "abc",
            "pid": 48211,
            "url": "http://127.0.0.1:4310",
            "started_at": "2026-12-25T00:00:00Z",
            "uptime_seconds": 273600,
            "running_turns": 3,
            "draining": false,
            "connected_clients": 3,
            "db_path": "/data/db.sqlite",
            "log_path": "/data/logs/server.log",
            "future_field": {"kept": true}
        }))
        .unwrap();
        assert_eq!(full.pid, 48211);
        assert_eq!(full.running_turns, 3);
        assert!(full.clients.is_empty());
        assert_eq!(full.phase(), BackendPhase::Running);
        assert!(full.is_local());

        let legacy: BackendStatus =
            serde_json::from_value(serde_json::json!({"status": "running"})).unwrap();
        assert_eq!(legacy.running_turns, 0);
        assert_eq!(legacy.version, "");

        let drain: BackendDrain =
            serde_json::from_value(serde_json::json!({"running_turns": 2, "draining": true}))
                .unwrap();
        assert_eq!((drain.running_turns, drain.draining), (2, true));
        let stop: BackendStop =
            serde_json::from_value(serde_json::json!({"interrupted_turns": 3})).unwrap();
        assert_eq!(stop.interrupted_turns, 3);
        let logs: BackendLogs = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(logs.lines.is_empty());
    }

    #[test]
    fn location_comes_from_the_url_host() {
        let status = |url: &str| BackendStatus {
            url: url.into(),
            ..BackendStatus::default()
        };
        assert!(status("http://127.0.0.1:4310").is_local());
        assert!(status("http://localhost:4310/").is_local());
        assert!(status("http://[::1]:4310").is_local());
        assert_eq!(status("http://spark:4310").remote_host(), Some("spark"));
        assert_eq!(
            status("https://build.tailnet.ts.net/api").remote_host(),
            Some("build.tailnet.ts.net")
        );
        assert_eq!(host_of("spark:4310"), None);
    }

    #[test]
    fn draining_wins_over_the_raw_status() {
        let status = BackendStatus {
            status: "running".into(),
            draining: true,
            ..BackendStatus::default()
        };
        assert_eq!(status.phase(), BackendPhase::Draining);
        assert_eq!(
            BackendStatus {
                status: "warming".into(),
                ..BackendStatus::default()
            }
            .phase(),
            BackendPhase::Other
        );
    }

    #[test]
    fn quit_asks_only_while_sessions_run_on_a_resident_backend() {
        let keep = BackendPreferences::default();
        assert_eq!(plan_quit(&keep, false, 3, false), QuitPlan::Default);
        assert_eq!(plan_quit(&keep, true, 3, false), QuitPlan::Confirm);
        assert_eq!(
            plan_quit(&keep, true, 0, false),
            QuitPlan::Quit(QuitScope::Ui)
        );
        assert_eq!(
            plan_quit(&keep, true, 3, true),
            QuitPlan::Quit(QuitScope::UiAndBackend)
        );
        let background = BackendPreferences {
            quit_behavior: QuitBehavior::KeepRunning,
            ..BackendPreferences::default()
        };
        assert_eq!(
            plan_quit(&background, true, 3, false),
            QuitPlan::Quit(QuitScope::Ui)
        );
        assert_eq!(
            plan_quit(&background, true, 3, true),
            QuitPlan::Quit(QuitScope::UiAndBackend)
        );
        let stop = BackendPreferences {
            quit_behavior: QuitBehavior::StopAll,
            ..BackendPreferences::default()
        };
        assert_eq!(
            plan_quit(&stop, true, 3, false),
            QuitPlan::Quit(QuitScope::UiAndBackend)
        );
        assert_eq!(
            plan_quit(&stop, true, 0, false),
            QuitPlan::Quit(QuitScope::UiAndBackend)
        );
    }

    #[test]
    fn sleep_is_held_off_only_while_turns_run_on_this_computer() {
        let on = BackendPreferences::default();
        assert!(on.prevent_sleep);
        assert!(!on.holds_off_sleep(0));
        assert!(on.holds_off_sleep(2));
        let off = BackendPreferences {
            prevent_sleep: false,
            ..BackendPreferences::default()
        };
        assert!(!off.holds_off_sleep(2));
        let remote = BackendPreferences {
            location: RunLocation::Remote(RemoteEndpoint {
                url: "http://spark:4310".into(),
                route: RemoteRoute::Tailscale,
            }),
            ..BackendPreferences::default()
        };
        assert!(!remote.holds_off_sleep(2));
    }

    #[test]
    fn drain_notice_names_the_update_target_only_when_versions_differ() {
        let draining = BackendStatus {
            status: "draining".into(),
            version: "0.1.81".into(),
            running_turns: 2,
            draining: true,
            ..BackendStatus::default()
        };
        assert_eq!(
            drain_notice(&draining, "v0.1.82"),
            Some(DrainNotice {
                running: 2,
                target_version: Some("0.1.82".into())
            })
        );
        assert_eq!(
            drain_notice(&draining, "0.1.81"),
            Some(DrainNotice {
                running: 2,
                target_version: None
            })
        );
        let idle = BackendStatus {
            running_turns: 0,
            ..draining.clone()
        };
        assert_eq!(drain_notice(&idle, "0.1.82"), None);
        let running = BackendStatus {
            status: "running".into(),
            draining: false,
            ..draining
        };
        assert_eq!(drain_notice(&running, "0.1.82"), None);
    }

    #[test]
    fn versions_compare_without_the_v_prefix_and_fall_back_to_the_contract() {
        let status = BackendStatus {
            version: "v0.1.81".into(),
            contract_rev: server_contract::CONTRACT_REV.into(),
            ..BackendStatus::default()
        };
        assert_eq!(
            version_relation(&status, "0.1.81"),
            VersionRelation::SameAsApp
        );
        assert_eq!(
            version_relation(&status, "0.1.82"),
            VersionRelation::Compatible
        );
        let other = BackendStatus {
            contract_rev: "an-older-contract".into(),
            ..status
        };
        assert_eq!(
            version_relation(&other, "0.1.82"),
            VersionRelation::Incompatible
        );
        assert_eq!(version_label("0.1.81"), "v0.1.81");
        assert_eq!(previous_patch("0.1.82"), "0.1.81");
        assert_eq!(previous_patch("v1.0.0"), "1.0.0");
    }

    #[test]
    fn elapsed_reads_in_both_languages() {
        assert_eq!(elapsed_label(14 * 60 + 5, Locale::Ja), "14 分");
        assert_eq!(elapsed_label(14 * 60, Locale::En), "14 min");
        assert_eq!(elapsed_label(2 * 3_600, Locale::En), "2 hr");
        assert_eq!(elapsed_label(10, Locale::Ja), "1 分未満");
    }

    #[test]
    fn the_default_host_reports_no_resident_backend_and_keeps_preferences() {
        let backend = InMemoryBackend::unattached(clock(), "0.1.82");
        assert_eq!(block_on(backend.status()).unwrap(), None);
        assert_eq!(block_on(backend.stop()), Err(HostError::Unsupported));
        let preferences = BackendPreferences {
            quit_behavior: QuitBehavior::StopAll,
            show_in_menu_bar: false,
            ..BackendPreferences::default()
        };
        block_on(backend.set_preferences(preferences.clone())).unwrap();
        assert_eq!(backend.preferences(), preferences);
        let check = block_on(backend.verify_remote(
            RemoteEndpoint {
                url: "http://spark:4310".into(),
                route: RemoteRoute::Tailscale,
            },
            "token".into(),
        ))
        .unwrap();
        assert!(!check.passed());
    }

    #[test]
    fn preview_operations_move_through_drain_stop_and_restart() {
        let clock = clock();
        let backend = InMemoryBackend::preview(PreviewScenario::Resident, clock.clone(), "0.1.82");
        let status = block_on(backend.status()).unwrap().unwrap();
        assert_eq!(status.version, "0.1.82");
        assert_eq!(status.running_turns, 3);
        assert_eq!(status.uptime_seconds, 3 * 86_400 + 4 * 3_600);
        clock.0.set(clock.0.get() + 60_000);
        assert_eq!(
            block_on(backend.status()).unwrap().unwrap().uptime_seconds,
            3 * 86_400 + 4 * 3_600 + 60
        );

        let drain = block_on(backend.drain()).unwrap();
        assert_eq!((drain.running_turns, drain.draining), (3, true));
        let notice = drain_notice(&block_on(backend.status()).unwrap().unwrap(), "0.1.82");
        assert_eq!(notice.map(|notice| notice.target_version), Some(None));

        let restarted = block_on(backend.restart_now()).unwrap();
        assert_eq!(restarted.interrupted_turns, 3);
        let status = block_on(backend.status()).unwrap().unwrap();
        assert_eq!(
            (status.phase(), status.running_turns, status.uptime_seconds),
            (BackendPhase::Running, 0, 0)
        );

        let stopped = block_on(backend.stop()).unwrap();
        assert_eq!(stopped.interrupted_turns, 0);
        assert_eq!(
            block_on(backend.status()).unwrap().unwrap().phase(),
            BackendPhase::Stopped
        );
        // With nothing running, a drain restarts at once.
        block_on(backend.restart_now()).unwrap();
        let drain = block_on(backend.drain()).unwrap();
        assert!(!drain.draining);
    }

    #[test]
    fn the_after_update_preview_waits_to_move_to_the_app_version() {
        let backend = InMemoryBackend::preview(PreviewScenario::AfterUpdate, clock(), "v0.1.82");
        let status = block_on(backend.status()).unwrap().unwrap();
        assert_eq!(status.version, "0.1.81");
        assert_eq!(
            drain_notice(&status, "0.1.82"),
            Some(DrainNotice {
                running: 2,
                target_version: Some("0.1.82".into())
            })
        );
        block_on(backend.restart_now()).unwrap();
        let status = block_on(backend.status()).unwrap().unwrap();
        assert_eq!(status.version, "0.1.82");
        assert_eq!(drain_notice(&status, "0.1.82"), None);
    }

    #[test]
    fn preview_checks_a_remote_host_and_switches_to_it() {
        let backend = InMemoryBackend::preview(PreviewScenario::Resident, clock(), "0.1.82");
        let endpoint = RemoteEndpoint {
            url: "http://spark:4310".into(),
            route: RemoteRoute::Tailscale,
        };
        let check = block_on(backend.verify_remote(endpoint.clone(), "secret".into())).unwrap();
        assert!(check.passed());
        assert_eq!(check.latency_ms, Some(24));
        let rejected = block_on(backend.verify_remote(endpoint.clone(), " ".into())).unwrap();
        assert!(!rejected.authenticated);
        assert!(block_on(backend.verify_remote(
            RemoteEndpoint {
                url: "spark".into(),
                route: RemoteRoute::SshTunnel,
            },
            "secret".into()
        ))
        .is_err());

        block_on(
            backend.switch_location(RunLocation::Remote(endpoint.clone()), Some("secret".into())),
        )
        .unwrap();
        let status = block_on(backend.status()).unwrap().unwrap();
        assert_eq!(status.remote_host(), Some("spark"));
        assert_eq!(status.uptime_seconds, 12 * 86_400 + 6 * 3_600);
        assert_eq!(
            backend.preferences().location,
            RunLocation::Remote(endpoint)
        );
        block_on(backend.prepare_quit(QuitScope::Ui)).unwrap();
        assert_eq!(backend.prepared_quit(), Some(QuitScope::Ui));
    }

    #[test]
    fn preferences_round_trip_with_defaults() {
        let stored: BackendPreferences = serde_json::from_value(serde_json::json!({
            "location": {"kind": "remote", "url": "http://spark:4310", "route": "ssh_tunnel"}
        }))
        .unwrap();
        assert_eq!(stored.quit_behavior, QuitBehavior::AskWhileRunning);
        assert!(stored.show_in_menu_bar && stored.prevent_sleep && !stored.start_at_login);
        assert_eq!(
            stored.location,
            RunLocation::Remote(RemoteEndpoint {
                url: "http://spark:4310".into(),
                route: RemoteRoute::SshTunnel,
            })
        );
    }
}
