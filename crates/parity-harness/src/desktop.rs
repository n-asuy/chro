//! Capturing scenes from the desktop build.
//!
//! The app runs on an isolated data directory whose `backend/` is a
//! materialized fixture profile. Before each scene the harness writes the
//! client config (`parity-config.json`: fixture revision, frozen clock,
//! locale, UI state, viewport); with it the app's parity probe (the
//! `parity-probe` feature) opens its window at the viewport and writes
//! `parity-snapshot.json` into the data directory every 250 ms.
//!
//! Scene steps (click, key, text, IME composition) reach the window through
//! `parity-input` in the data directory, delivered by the app to its window
//! itself rather than through the platform's input queue, the same way on
//! every platform; a window in the background takes them, and composition
//! needs no input method.
//!
//! Where the window lives is the run's [`WindowServer`]. On Linux it is a
//! virtual X display of the run's own, and frames come from the window
//! itself (`import -window`, lossless PNG). On macOS it is the machine's
//! window server, shared with its user: the parity build never activates
//! the app or a window and orders its window in behind the others, and no
//! frame is taken (the suite compares macOS geometry only).
//!
//! The app takes shell routes from `parity-route` in the data directory
//! (written in one step; the app removes it once the route is open); scene
//! state the server holds (theme, language, onboarding) is written into the stopped
//! profile before the app starts, through the same server build.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::capture::{CaptureTarget, ClientParityConfig, SampleGate, SceneServer};
use crate::capture_spec::{Locale, Modifier, SceneSpec, Theme};
use crate::fixture::REVISION_FILE;
use crate::server::{IsolatedServer, ServerClient};
use crate::web_suite::{PollClock, ProbeSnapshot, SystemPollClock};

/// The profile inside a desktop data directory (the app keeps its database
/// at `<data>/backend/db.sqlite`).
pub const DATA_DIR_PROFILE: &str = "backend";
/// Where the app's probe writes its snapshots.
pub const SNAPSHOT_FILE: &str = "parity-snapshot.json";
/// The client config the app reads from the data directory.
pub const CONFIG_FILE: &str = "parity-config.json";
/// The app's combined output inside the data directory.
pub const APP_LOG: &str = "app.log";

/// Where the app's embedded server publishes its address and bearer token,
/// next to its database (`backend-client`'s sidecar discovery record).
pub const SIDECAR_FILE: &str = "sidecar-v1.json";

/// The app's embedded server.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct SidecarEndpoint {
    pub base_url: String,
    pub token: String,
}

/// The running app's server, from the sidecar record in `profile`.
pub fn sidecar_endpoint(profile: &Path) -> Result<SidecarEndpoint> {
    crate::load_json(&profile.join(SIDECAR_FILE)).context("find the app's server")
}

/// The file the app takes a shell route from (S7's route opener).
pub const ROUTE_FILE: &str = "parity-route";

/// Hand `route` to the app (it removes the file once the route is open).
pub fn write_route(data_dir: &Path, route: &str) -> Result<()> {
    hand_over(data_dir, ROUTE_FILE, route.as_bytes()).context("hand the route to the app")
}

/// Whether the app took the last route handed to it (it removes the file).
pub fn route_taken(data_dir: &Path) -> bool {
    !data_dir.join(ROUTE_FILE).exists()
}

/// The file the app takes one scene step from, delivered to its window
/// itself, so a window in the background takes it.
pub const INPUT_FILE: &str = "parity-input";
/// Where the app leaves the reason a step could not be delivered.
pub const INPUT_ERROR_FILE: &str = "parity-input-error";

/// A scene step in the app's `parity-input` format (`action` names it).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum InputStep<'a> {
    /// Primary button at window-relative logical px.
    Click {
        x: f32,
        y: f32,
    },
    /// A DOM `KeyboardEvent.key` name.
    Key {
        key: &'a str,
        modifiers: &'a [Modifier],
    },
    Type {
        text: &'a str,
    },
    ImeCompose {
        text: &'a str,
    },
    ImeCommit {
        text: &'a str,
    },
}

/// Hand `step` to the app, clearing the reason a previous step left.
pub fn write_input(data_dir: &Path, step: &InputStep<'_>) -> Result<()> {
    match std::fs::remove_file(data_dir.join(INPUT_ERROR_FILE)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("clear the previous input error"),
    }
    let bytes = serde_json::to_vec(step).context("encode the input step")?;
    hand_over(data_dir, INPUT_FILE, &bytes).context("hand the input step to the app")
}

/// `None` while the app has not taken the last step; then whether it was
/// delivered, with the app's reason when it was not.
pub fn input_outcome(data_dir: &Path) -> Option<Result<()>> {
    if data_dir.join(INPUT_FILE).exists() {
        return None;
    }
    Some(
        match std::fs::read_to_string(data_dir.join(INPUT_ERROR_FILE)) {
            Ok(reason) => Err(anyhow::anyhow!(
                "the app did not deliver the step: {}",
                reason.trim()
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("read the input error"),
        },
    )
}

/// Write `bytes` to `name` in `data_dir` through a temporary file and a
/// rename, so the app never reads half of it.
fn hand_over(data_dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut temporary =
        tempfile::NamedTempFile::new_in(data_dir).with_context(|| format!("create {name}"))?;
    temporary
        .write_all(bytes)
        .with_context(|| format!("write {name}"))?;
    temporary
        .persist(data_dir.join(name))
        .map_err(|error| error.error)
        .with_context(|| format!("rename into {name}"))?;
    Ok(())
}

/// Where the app's window lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowServer {
    /// An X display of the run's own (`Xvfb`): the harness places the
    /// window and reads its frames.
    VirtualX11 { display: String },
    /// The machine's own window server, shared with its user (macOS): the
    /// window stays in the background and only geometry is recorded.
    Shared,
}

/// An X server of its own (`Xvfb`) for the run.
pub struct VirtualDisplay {
    child: Child,
    display: String,
}

impl VirtualDisplay {
    pub fn start(number: u32, size: (u32, u32), timeout: Duration) -> Result<Self> {
        let display = format!(":{number}");
        let socket = PathBuf::from(format!("/tmp/.X11-unix/X{number}"));
        if socket.exists() {
            bail!("display {display} is already in use ({})", socket.display());
        }
        let child = process::std_command("Xvfb")
            .arg(&display)
            .args(["-screen", "0", &format!("{}x{}x24", size.0, size.1)])
            .args(["-nolisten", "tcp"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("start Xvfb")?;
        let mut virtual_display = Self { child, display };
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        while !socket.exists() {
            if let Some(status) = virtual_display.child.try_wait()? {
                bail!("Xvfb exited with {status}");
            }
            if clock.now().saturating_sub(start) > timeout {
                bail!("Xvfb did not open {}", virtual_display.display);
            }
            clock.sleep(Duration::from_millis(50));
        }
        Ok(virtual_display)
    }

    pub fn display(&self) -> &str {
        &self.display
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The desktop app as a capture target.
pub struct DesktopTarget {
    app: PathBuf,
    data_dir: PathBuf,
    windows: WindowServer,
    timeout: Duration,
    running: Option<RunningApp>,
    gate: SampleGate,
}

struct RunningApp {
    child: Child,
    window: String,
}

impl DesktopTarget {
    /// `data_dir` must hold a materialized profile in `backend/`. Both
    /// paths reach the app absolute: it derives caches that must be absolute
    /// from its data directory.
    pub fn new(
        app: &Path,
        data_dir: &Path,
        windows: WindowServer,
        timeout: Duration,
    ) -> Result<Self> {
        let revision = data_dir.join(DATA_DIR_PROFILE).join(REVISION_FILE);
        if !revision.is_file() {
            bail!(
                "{} is missing (materialize the fixture into {} first)",
                revision.display(),
                data_dir.join(DATA_DIR_PROFILE).display()
            );
        }
        Ok(Self {
            app: std::path::absolute(app).context("resolve the app's path")?,
            data_dir: std::path::absolute(data_dir).context("resolve the data directory")?,
            windows,
            timeout,
            running: None,
            gate: SampleGate::default(),
        })
    }

    fn acted(&mut self) {
        self.gate.action();
    }

    fn running(&self) -> Result<&RunningApp> {
        self.running.as_ref().context("the app is not running")
    }

    /// The run's X display.
    fn display(&self) -> Result<&str> {
        match &self.windows {
            WindowServer::VirtualX11 { display } => Ok(display),
            WindowServer::Shared => bail!("a shared window server has no display of the run's own"),
        }
    }

    fn xdotool(&self, args: &[&str]) -> Result<String> {
        run_tool("xdotool", args, self.display()?)
    }

    /// Hand `step` to the app and wait until it was delivered.
    fn deliver(&mut self, step: &InputStep<'_>) -> Result<()> {
        write_input(&self.data_dir, step)?;
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        loop {
            if let Some(outcome) = input_outcome(&self.data_dir) {
                outcome?;
                self.acted();
                return Ok(());
            }
            self.check_running()?;
            if clock.now().saturating_sub(start) > self.timeout {
                bail!(
                    "the app did not take the step within {} s",
                    self.timeout.as_secs()
                );
            }
            clock.sleep(Duration::from_millis(50));
        }
    }

    /// The app's largest visible top-level window, once it has one. The
    /// display is the run's own, so every window on it is the app's (GPUI
    /// does not set `_NET_WM_PID` on X11, so a search by pid finds nothing).
    fn find_window(&mut self) -> Result<String> {
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        let display = self.display()?.to_string();
        loop {
            self.check_running()?;
            let listed = run_tool(
                "xdotool",
                &["search", "--onlyvisible", "--maxdepth", "1", "."],
                &display,
            )
            .unwrap_or_default();
            let mut largest: Option<(u64, String)> = None;
            for window in listed.lines().map(str::trim).filter(|id| !id.is_empty()) {
                let Ok(geometry) = self.xdotool(&["getwindowgeometry", "--shell", window]) else {
                    continue;
                };
                let value = |name: &str| -> u64 {
                    geometry
                        .lines()
                        .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(0)
                };
                let area = value("WIDTH") * value("HEIGHT");
                if largest.as_ref().is_none_or(|(best, _)| area > *best) {
                    largest = Some((area, window.to_string()));
                }
            }
            if let Some((_, window)) = largest {
                return Ok(window);
            }
            if clock.now().saturating_sub(start) > self.timeout {
                let tree = run_tool("xwininfo", &["-root", "-children"], &display)
                    .unwrap_or_else(|error| format!("{error:#}"));
                bail!(
                    "the app showed no window within {} s (probe snapshot written: {}); \
                     top-level windows: {}",
                    self.timeout.as_secs(),
                    self.snapshot_path().exists(),
                    tree.trim()
                );
            }
            clock.sleep(Duration::from_millis(200));
        }
    }

    /// Wait until the app took the route handed to it.
    fn wait_for_route(&mut self) -> Result<()> {
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        while !route_taken(&self.data_dir) {
            self.check_running()?;
            if clock.now().saturating_sub(start) > self.timeout {
                bail!(
                    "the app did not take its route within {} s",
                    self.timeout.as_secs()
                );
            }
            clock.sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// An error with the app's log when the app has exited.
    fn check_running(&mut self) -> Result<()> {
        let running = self.running.as_mut().context("the app is not running")?;
        if let Some(status) = running.child.try_wait()? {
            let log = std::fs::read_to_string(self.data_dir.join(APP_LOG)).unwrap_or_default();
            bail!("the app exited with {status}: {}", log.trim());
        }
        Ok(())
    }

    fn snapshot_path(&self) -> PathBuf {
        self.data_dir.join(SNAPSHOT_FILE)
    }
}

impl CaptureTarget for DesktopTarget {
    fn open(&mut self, scene: &SceneSpec, config: &ClientParityConfig) -> Result<()> {
        self.close()?;
        match std::fs::remove_file(self.snapshot_path()) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("remove the previous snapshot"),
        }
        crate::write_pretty_json(&self.data_dir.join(CONFIG_FILE), config)?;
        // The window opens the route once it has hydrated.
        write_route(&self.data_dir, &scene.route)?;
        let log =
            std::fs::File::create(self.data_dir.join(APP_LOG)).context("create the app log")?;
        let mut command = process::std_command(&self.app);
        command
            .arg("--data-dir")
            .arg(&self.data_dir)
            .env_clear()
            .envs(app_environment(
                std::env::vars_os(),
                &self.windows,
                scene.scale,
            ))
            .stdin(Stdio::null())
            .stdout(log.try_clone().context("share the app log")?)
            .stderr(log);
        // Its own process group, so closing the scene also stops the
        // server and agents the app starts (they stay in the group).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command
            .spawn()
            .with_context(|| format!("start {}", self.app.display()))?;
        self.running = Some(RunningApp {
            child,
            window: String::new(),
        });
        // On a shared window server the app places its window itself, at
        // the config's viewport, without activating it.
        if let WindowServer::VirtualX11 { .. } = self.windows {
            let window = self.find_window()?;
            let (width, height) = scene.capture_size()?;
            self.xdotool(&["windowmove", "--sync", &window, "0", "0"])?;
            self.xdotool(&[
                "windowsize",
                "--sync",
                &window,
                &width.to_string(),
                &height.to_string(),
            ])?;
            self.xdotool(&["windowfocus", "--sync", &window])?;
            if let Some(running) = self.running.as_mut() {
                running.window = window;
            }
        }
        self.wait_for_route()?;
        self.gate = SampleGate::default();
        Ok(())
    }

    fn route(&mut self, route: &str) -> Result<()> {
        write_route(&self.data_dir, route)?;
        self.wait_for_route()?;
        self.acted();
        Ok(())
    }

    /// The first probe sample that can speak for the window after the last
    /// action (see [`SampleGate`]).
    fn snapshot(&mut self) -> Result<ProbeSnapshot> {
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        loop {
            if let Some(status) = self
                .running
                .as_mut()
                .context("the app is not running")?
                .child
                .try_wait()?
            {
                let log = std::fs::read_to_string(self.data_dir.join(APP_LOG)).unwrap_or_default();
                bail!("the app exited with {status}: {}", log.trim());
            }
            if let Ok(bytes) = std::fs::read(self.snapshot_path()) {
                let snapshot: ProbeSnapshot =
                    serde_json::from_slice(&bytes).context("decode the probe snapshot")?;
                if self.gate.accept(snapshot.sample) {
                    return Ok(snapshot);
                }
            }
            if clock.now().saturating_sub(start) > self.timeout {
                bail!(
                    "no probe sample in {} within {} s",
                    self.snapshot_path().display(),
                    self.timeout.as_secs()
                );
            }
            clock.sleep(Duration::from_millis(50));
        }
    }

    fn click(&mut self, x: f32, y: f32) -> Result<()> {
        self.deliver(&InputStep::Click { x, y })
    }

    fn key(&mut self, key: &str, modifiers: &[Modifier]) -> Result<()> {
        self.deliver(&InputStep::Key { key, modifiers })
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.deliver(&InputStep::Type { text })
    }

    fn ime_compose(&mut self, text: &str) -> Result<()> {
        self.deliver(&InputStep::ImeCompose { text })
    }

    fn ime_commit(&mut self, text: &str) -> Result<()> {
        self.deliver(&InputStep::ImeCommit { text })
    }

    /// No frame on a shared window server: geometry only.
    fn screenshot(&mut self) -> Result<Option<Vec<u8>>> {
        let display = match &self.windows {
            WindowServer::VirtualX11 { display } => display.clone(),
            WindowServer::Shared => return Ok(None),
        };
        let window = self.running()?.window.clone();
        let output = process::std_command("import")
            .args(["-window", &window, "png:-"])
            .env("DISPLAY", &display)
            .output()
            .context("run import")?;
        if !output.status.success() {
            bail!(
                "import failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(Some(output.stdout))
    }

    /// Stop the app and every process of its group (its embedded server
    /// holds the profile's database), and wait until the group is gone, so
    /// the next scene's state can be written into the profile.
    fn close(&mut self) -> Result<()> {
        let Some(mut running) = self.running.take() else {
            return Ok(());
        };
        let group = format!("-{}", running.child.id());
        let _ = process::std_command("kill")
            .args(["-KILL", "--", &group])
            .status();
        running.child.wait().context("wait for the app")?;
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        loop {
            let alive = process::std_command("kill")
                .args(["-0", "--", &group])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                return Ok(());
            }
            if clock.now().saturating_sub(start) > self.timeout {
                bail!("processes of the app's group {group} outlived the app");
            }
            clock.sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for DesktopTarget {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// The app's environment: the caller's variables without any `CHRO_*`; on
/// a virtual X display, that display at the scene's scale. A shared window
/// server keeps its own display and scale.
pub fn app_environment(
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    windows: &WindowServer,
    scale: f32,
) -> Vec<(OsString, OsString)> {
    let virtual_display = match windows {
        WindowServer::VirtualX11 { display } => Some(display),
        WindowServer::Shared => None,
    };
    let mut environment: Vec<(OsString, OsString)> = inherited
        .into_iter()
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !name.starts_with("CHRO_")
                && (virtual_display.is_none() || (name != "DISPLAY" && name != "WAYLAND_DISPLAY"))
        })
        .collect();
    if let Some(display) = virtual_display {
        environment.push(("DISPLAY".into(), display.into()));
        environment.push(("GPUI_X11_SCALE_FACTOR".into(), scale.to_string().into()));
    }
    environment
}

fn run_tool(tool: &str, args: &[&str], display: &str) -> Result<String> {
    let output = process::std_command(tool)
        .args(args)
        .env("DISPLAY", display)
        .output()
        .with_context(|| format!("run {tool}"))?;
    if !output.status.success() {
        bail!(
            "{tool} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Scene state for the desktop: written into the stopped profile through
/// an isolated server before the app starts (the app's embedded server reads
/// the same database and `config.json`), except approvals, which live in the
/// running app's server.
pub struct DesktopSceneServer {
    server: PathBuf,
    profile: PathBuf,
    timeout: Duration,
}

impl DesktopSceneServer {
    pub fn new(server: &Path, data_dir: &Path, timeout: Duration) -> Self {
        Self {
            server: server.to_path_buf(),
            profile: data_dir.join(DATA_DIR_PROFILE),
            timeout,
        }
    }

    fn with_stopped_profile(
        &self,
        apply: impl FnOnce(&mut ServerClient) -> Result<()>,
    ) -> Result<()> {
        let running = IsolatedServer::start(
            &self.server,
            &self.profile,
            None,
            &mut SystemPollClock::default(),
            self.timeout,
        )?;
        let mut client = ServerClient::for_runtime(running.runtime())?;
        apply(&mut client)?;
        running.stop()
    }
}

impl SceneServer for DesktopSceneServer {
    fn apply_appearance(&mut self, theme: Theme, locale: Locale) -> Result<()> {
        self.with_stopped_profile(|client| client.apply_appearance(theme, locale))
    }

    fn apply_ui_state(
        &mut self,
        ui_state: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        self.with_stopped_profile(|client| client.apply_ui_state(ui_state))
    }

    fn create_approval(
        &mut self,
        task_run_id: &str,
        tool_name: &str,
        tool_input: &serde_json::Value,
    ) -> Result<()> {
        let endpoint = sidecar_endpoint(&self.profile)?;
        ServerClient::new(&endpoint.base_url, &endpoint.token)?.create_approval(
            task_run_id,
            tool_name,
            tool_input,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_server_is_found_through_its_sidecar_record() {
        let profile = tempfile::tempdir().unwrap();
        assert!(
            sidecar_endpoint(profile.path()).is_err(),
            "no app server yet"
        );
        std::fs::write(
            profile.path().join(SIDECAR_FILE),
            r#"{"schema_version":1,"pid":42,"base_url":"http://127.0.0.1:4310","token":"t"}"#,
        )
        .unwrap();
        assert_eq!(
            sidecar_endpoint(profile.path()).unwrap(),
            SidecarEndpoint {
                base_url: "http://127.0.0.1:4310".to_string(),
                token: "t".to_string(),
            }
        );
    }

    #[test]
    fn a_route_is_handed_over_in_one_file_and_taken_by_removal() {
        let data = tempfile::tempdir().unwrap();
        write_route(data.path(), "/view/settings").unwrap();
        assert_eq!(
            std::fs::read_to_string(data.path().join(ROUTE_FILE)).unwrap(),
            "/view/settings"
        );
        let names: Vec<String> = std::fs::read_dir(data.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![ROUTE_FILE.to_string()],
            "no temporary file is left"
        );
        assert!(!route_taken(data.path()));
        std::fs::remove_file(data.path().join(ROUTE_FILE)).unwrap();
        assert!(route_taken(data.path()));
    }

    #[test]
    fn the_app_runs_on_the_runs_display_without_chro_variables() {
        let environment = app_environment(
            [
                ("PATH", "/usr/bin"),
                ("DISPLAY", ":0"),
                ("CHRO_RUNTIME_FILE", "/x"),
            ]
            .map(|(name, value)| (OsString::from(name), OsString::from(value))),
            &WindowServer::VirtualX11 {
                display: ":99".to_string(),
            },
            2.0,
        );
        let rendered: Vec<String> = environment
            .iter()
            .map(|(name, value)| format!("{}={}", name.to_string_lossy(), value.to_string_lossy()))
            .collect();
        assert_eq!(
            rendered,
            vec!["PATH=/usr/bin", "DISPLAY=:99", "GPUI_X11_SCALE_FACTOR=2"]
        );
    }

    #[test]
    fn on_a_shared_window_server_the_app_keeps_its_display_without_chro_variables() {
        let environment = app_environment(
            [
                ("PATH", "/usr/bin"),
                ("CHRO_RUNTIME_FILE", "/x"),
                ("HOME", "/h"),
            ]
            .map(|(name, value)| (OsString::from(name), OsString::from(value))),
            &WindowServer::Shared,
            2.0,
        );
        let names: Vec<String> = environment
            .iter()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["PATH", "HOME"]);
    }

    #[test]
    fn the_app_is_started_with_absolute_paths() {
        // The app refuses a relative data directory (it derives caches that
        // must be absolute from it), so a relative argument is resolved here.
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("data").join(DATA_DIR_PROFILE);
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join(REVISION_FILE), "rev").unwrap();
        let relative = pathdiff(root.path());
        let target = DesktopTarget::new(
            &relative.join("bin/app"),
            &relative.join("data"),
            WindowServer::Shared,
            Duration::from_secs(1),
        )
        .unwrap();
        assert!(target.app.is_absolute(), "{}", target.app.display());
        assert!(
            target.data_dir.is_absolute(),
            "{}",
            target.data_dir.display()
        );
        assert_eq!(
            std::fs::canonicalize(&target.data_dir).unwrap(),
            std::fs::canonicalize(root.path().join("data")).unwrap()
        );
    }

    /// `dir` relative to the current directory.
    fn pathdiff(dir: &Path) -> PathBuf {
        let current = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        let common = current
            .ancestors()
            .find(|ancestor| dir.starts_with(ancestor))
            .unwrap();
        let ups = current.strip_prefix(common).unwrap().components().count();
        let mut relative: PathBuf = std::iter::repeat_n("..", ups).collect();
        relative.push(dir.strip_prefix(common).unwrap());
        relative
    }

    #[test]
    fn steps_reach_the_app_in_its_input_format() {
        let encoded = |step: &InputStep<'_>| serde_json::to_value(step).unwrap();
        assert_eq!(
            encoded(&InputStep::Key {
                key: "k",
                modifiers: &[Modifier::Primary]
            }),
            serde_json::json!({"action": "key", "key": "k", "modifiers": ["primary"]})
        );
        assert_eq!(
            encoded(&InputStep::Click { x: 12.5, y: 40.0 }),
            serde_json::json!({"action": "click", "x": 12.5, "y": 40.0})
        );
        assert_eq!(
            encoded(&InputStep::Type { text: "hi" }),
            serde_json::json!({"action": "type", "text": "hi"})
        );
        assert_eq!(
            encoded(&InputStep::ImeCompose { text: "にほん" }),
            serde_json::json!({"action": "ime_compose", "text": "にほん"})
        );
        assert_eq!(
            encoded(&InputStep::ImeCommit { text: "日本" }),
            serde_json::json!({"action": "ime_commit", "text": "日本"})
        );
    }

    #[test]
    fn a_step_is_delivered_when_the_app_removes_it_and_failed_when_it_leaves_a_reason() {
        let data = tempfile::tempdir().unwrap();
        let input = data.path().join(INPUT_FILE);
        let error = data.path().join(INPUT_ERROR_FILE);
        write_input(data.path(), &InputStep::Type { text: "a" }).unwrap();
        assert!(input_outcome(data.path()).is_none(), "not taken yet");
        std::fs::remove_file(&input).unwrap();
        assert!(input_outcome(data.path()).unwrap().is_ok());

        write_input(
            data.path(),
            &InputStep::Key {
                key: "F13",
                modifiers: &[],
            },
        )
        .unwrap();
        std::fs::write(&error, "unknown key \"F13\"").unwrap();
        std::fs::remove_file(&input).unwrap();
        let failed = input_outcome(data.path()).unwrap().unwrap_err();
        assert!(format!("{failed:#}").contains("unknown key"), "{failed:#}");

        // The next step starts without the previous step's reason.
        write_input(data.path(), &InputStep::Type { text: "b" }).unwrap();
        assert!(!error.exists());
        std::fs::remove_file(&input).unwrap();
        assert!(input_outcome(data.path()).unwrap().is_ok());
    }
}
