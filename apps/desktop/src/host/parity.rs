//! The parity probe's desktop side (plan W5, E5): a profile prepared for a
//! parity capture holds `parity-config.json`, the client config the parity
//! harness writes (fixture revision, frozen wall time, time zone, locale and
//! UI state to store before the shell opens). With it, shared UI runs on a
//! frozen clock, the UI state is stored, and the primary window is sampled
//! every 250 ms, each snapshot replacing `<data dir>/parity-snapshot.json`.
//! A profile without the file is never probed, so the probe cannot attach to
//! a user's data. The server's profile is `<data dir>/backend` (its
//! `db.sqlite` and the fixture repository beside it), where a parity
//! profile is materialized.
//!
//! The harness opens a shell route (`/view/settings`, a session route with
//! its `reveal`, `/view/command-palette`) by writing it to
//! `<data dir>/parity-route` in one step (write a temporary file, rename
//! it). Before each sample the window opens the route it finds there, once
//! it has hydrated, and removes the file, which tells the harness the route
//! was taken; the samples that follow show it. This is how a capture starts
//! on a route that has no `chro://` link and changes route while running.
//!
//! A capture never takes the user's foreground: the process activates no
//! window, the window opens at the config's viewport and is ordered in
//! without becoming key, and the harness's interactions reach it through
//! `<data dir>/parity-input` instead of the platform's input queue. The
//! harness writes one step there in one step, as JSON
//! ([`ParityInput`]: `click`, `key`, `type`, `ime_compose`, `ime_commit`);
//! before the next sample the window takes it and removes the file. A step
//! the window cannot take is removed too, and its reason is written to
//! `<data dir>/parity-input-error`.

use std::cell::Cell;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ::shell::parity_probe::{FrozenClock, ParityInput, ParitySnapshot, ProbeIdentity};
use ::shell::ChroShell;
use gpui::{App, AppContext as _, WindowHandle};
use serde::Deserialize;
use ui_core::host::Clock;

const CONFIG_FILE: &str = "parity-config.json";
const SNAPSHOT_FILE: &str = "parity-snapshot.json";
const ROUTE_FILE: &str = "parity-route";
const INPUT_FILE: &str = "parity-input";
const INPUT_ERROR_FILE: &str = "parity-input-error";
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

/// The parity harness's client config (`ClientParityConfig`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ClientConfig {
    /// Reported back as the snapshot's `fixture_revision`.
    pub(crate) fixture_revision: String,
    /// The host clock's wall time, frozen; the monotonic tick stays at 0.
    pub(crate) unix_millis: i64,
    /// IANA zone the host reports.
    pub(crate) timezone: String,
    /// The host environment's locale.
    pub(crate) locale: String,
    /// UI state to store before the shell reads the backend's.
    pub(crate) ui_state: serde_json::Map<String, serde_json::Value>,
    /// The scene's viewport in logical px: the window's content size. A
    /// config without it keeps the restored window size.
    #[serde(default)]
    pub(crate) viewport: Option<(f32, f32)>,
}

impl ClientConfig {
    /// The config in the profile at `directory`, when it is prepared for a
    /// parity capture. A file that does not parse is reported and ignored.
    pub(crate) fn load(directory: &Path) -> Option<Self> {
        let path = directory.join(CONFIG_FILE);
        let bytes = std::fs::read(&path).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(config) => Some(config),
            Err(error) => {
                tracing::error!(%error, path = %path.display(), "parity config not read");
                None
            }
        }
    }

    /// The capture's frozen clock over the process clock; shared UI's motion
    /// lands at once from now on, since nothing can finish on it.
    pub(crate) fn frozen_clock(&self, process: Rc<dyn Clock>) -> Rc<dyn Clock> {
        ::shell::motion::land_at_once(true);
        Rc::new(FrozenClock::new(
            process,
            self.unix_millis,
            self.timezone.clone(),
            self.locale.clone(),
        ))
    }

    /// The capture window's bounds: the viewport at the primary display's
    /// top-left corner, or `restored` without a viewport. The window stays on
    /// a display because a window AppKit reports occluded gets no frames, so
    /// it could never be sampled.
    pub(crate) fn window_bounds(&self, restored: gpui::WindowBounds) -> gpui::WindowBounds {
        match self.viewport {
            Some((width, height)) => gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::Point::default(),
                gpui::size(gpui::px(width), gpui::px(height)),
            )),
            None => restored,
        }
    }

    fn identity(&self) -> ProbeIdentity {
        ProbeIdentity {
            fixture_revision: self.fixture_revision.clone(),
            binary: format!(
                "chro-gpui {} {}",
                env!("CARGO_PKG_VERSION"),
                server_contract::SOURCE_COMMIT
            ),
        }
    }
}

/// Orders `window` in without activating the app or making it key; a
/// shell window opens hidden and is otherwise shown by activating it.
pub(crate) fn show_in_background(window: &gpui::Window) {
    #[cfg(target_os = "macos")]
    if let Some(native) = crate::host::edge::native::ns_window(window) {
        native.orderFront(None);
    }
    #[cfg(target_os = "windows")]
    if let Some(raw_window_handle::RawWindowHandle::Win32(handle)) =
        raw_window_handle::HasWindowHandle::window_handle(window)
            .ok()
            .map(|handle| handle.as_raw())
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};
        // SAFETY: the handle is the live window's, read from it just now.
        let _ = unsafe {
            ShowWindow(
                HWND(handle.hwnd.get() as *mut std::ffi::c_void),
                SW_SHOWNOACTIVATE,
            )
        };
    }
    // An X11 window opened hidden stays unmapped until the app maps it;
    // mapping it does not focus it. A Wayland surface shows once it has a
    // frame and has no window handle to map.
    #[cfg(target_os = "linux")]
    crate::host::edge::native::reveal_window(window);
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let _ = window;
}

/// Stores the config's UI state in `window`'s shell and samples it into
/// `directory`.
pub(crate) fn start(
    config: ClientConfig,
    directory: PathBuf,
    window: WindowHandle<ChroShell>,
    cx: &mut App,
) {
    let identity = config.identity();
    let _ = window.update(cx, |shell, _, _| shell.preset_ui_state(config.ui_state));
    let Ok(shell) = window.entity(cx) else {
        return;
    };
    let path = directory.join(SNAPSHOT_FILE);
    let route_file = directory.join(ROUTE_FILE);
    let input_file = directory.join(INPUT_FILE);
    let sampling = Rc::new(Cell::new(false));
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(SAMPLE_INTERVAL).await;
        if sampling.get() {
            continue;
        }
        sampling.set(true);
        let path = path.clone();
        let finished = sampling.clone();
        let identity = identity.clone();
        // The window's handlers update the shell, so a step is delivered
        // outside its update.
        let delivered = cx.update_window(window.into(), |_, window, cx| {
            deliver_requested_input(&input_file, &shell, window, cx)
        });
        if delivered.is_err() {
            break;
        }
        let sampled = window.update(cx, |shell, window, cx| {
            open_requested_route(&route_file, shell, window, cx);
            shell.parity_sample(identity, window, cx, move |snapshot, _| {
                if let Err(error) = write_snapshot(&path, &snapshot) {
                    tracing::warn!(%error, path = %path.display(), "parity snapshot not written");
                }
                finished.set(false);
            });
        });
        if sampled.is_err() {
            break;
        }
    })
    .detach();
}

/// Opens the route the harness wrote to `route_file`, if any, and removes
/// the file once the shell took it; a shell still hydrating leaves it.
fn open_requested_route(
    route_file: &Path,
    shell: &mut ChroShell,
    window: &mut gpui::Window,
    cx: &mut gpui::Context<ChroShell>,
) {
    let route = match std::fs::read_to_string(route_file) {
        Ok(route) => route,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(%error, path = %route_file.display(), "parity route not read");
            return;
        }
    };
    if !shell.parity_open_route(route.trim(), window, cx) {
        return;
    }
    if let Err(error) = std::fs::remove_file(route_file) {
        tracing::warn!(%error, path = %route_file.display(), "parity route not removed");
    }
}

/// Delivers the step the harness wrote to `input_file`, if any, and removes
/// the file; a step the window cannot take leaves its reason beside it.
fn deliver_requested_input(
    input_file: &Path,
    shell: &gpui::Entity<ChroShell>,
    window: &mut gpui::Window,
    cx: &mut App,
) {
    let bytes = match std::fs::read(input_file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(%error, path = %input_file.display(), "parity input not read");
            return;
        }
    };
    let delivered = serde_json::from_slice::<ParityInput>(&bytes)
        .map_err(|error| format!("unreadable step: {error}"))
        .and_then(|step| ChroShell::parity_input(shell, &step, window, cx));
    let error_file = input_file.with_file_name(INPUT_ERROR_FILE);
    if let Err(reason) = delivered {
        tracing::warn!(%reason, "parity input not delivered");
        if let Err(error) = std::fs::write(&error_file, reason) {
            tracing::warn!(%error, path = %error_file.display(), "parity input error not written");
        }
    }
    if let Err(error) = std::fs::remove_file(input_file) {
        tracing::warn!(%error, path = %input_file.display(), "parity input not removed");
    }
}

/// Replaces the snapshot file in one step.
fn write_snapshot(path: &Path, snapshot: &ParitySnapshot) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&bytes)?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_profile_prepared_for_a_capture_is_probed() {
        let profile = tempfile::tempdir().unwrap();
        assert_eq!(
            ClientConfig::load(profile.path()),
            None,
            "a user profile has no config"
        );
        std::fs::write(profile.path().join(CONFIG_FILE), "not json").unwrap();
        assert_eq!(
            ClientConfig::load(profile.path()),
            None,
            "an unreadable config is ignored"
        );
        std::fs::write(
            profile.path().join(CONFIG_FILE),
            r#"{"fixture_revision":"abc123","unix_millis":1796000000000,"timezone":"UTC",
                "locale":"ja","ui_state":{"chro:onboarding:v1:complete":true}}"#,
        )
        .unwrap();
        let config = ClientConfig::load(profile.path()).expect("a capture profile is probed");
        assert_eq!(config.fixture_revision, "abc123");
        assert_eq!(
            config.ui_state.get("chro:onboarding:v1:complete"),
            Some(&serde_json::Value::Bool(true))
        );
        assert!(config.identity().binary.starts_with("chro-gpui "));
        let restored = gpui::WindowBounds::Maximized(gpui::Bounds::default());
        assert_eq!(
            config.window_bounds(restored),
            restored,
            "a config without a viewport keeps the restored size"
        );
        let config = ClientConfig {
            viewport: Some((1440.0, 900.0)),
            ..config
        };
        assert_eq!(
            config.window_bounds(restored),
            gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::Point::default(),
                gpui::size(gpui::px(1440.0), gpui::px(900.0))
            ))
        );
        let clock = config.frozen_clock(Rc::new(super::super::clock::DesktopClock::new(
            std::time::Instant::now(),
        )));
        assert_eq!(clock.monotonic(), ui_core::host::Tick(0));
        assert_eq!(clock.unix_millis(), 1_796_000_000_000);
        assert_eq!(clock.environment().locale, "ja");
    }
}
