//! The host services shared UI reads through the portable contract
//! (`ui_core::host`).
//!
//! Shared views and controllers never read `std::time::Instant` or the
//! system clock; they ask [`ShellHost`] for the injected [`Clock`]. The
//! entry point installs it once per process before any window opens, and
//! every entity reads it from the app, so widgets built outside the shell
//! (text inputs created by the entry point) see the same clock.

use std::rc::Rc;
use std::sync::OnceLock;

use gpui::{App, Global};
use ui_core::host::{Clock, Platform, Tick};

use crate::backend_control::{BackendHost, InMemoryBackend, PreviewScenario};

/// The platform of the process's host, recorded by the first install.
static PLATFORM: OnceLock<Platform> = OnceLock::new();

/// The platform the host runs on: what shortcut labels, window chrome and
/// platform-specific copy follow. Until a host is installed (unit tests of
/// pure views) it reads as macOS.
pub fn platform() -> Platform {
    PLATFORM.get().copied().unwrap_or(Platform::Mac)
}

/// The contract objects shared UI depends on.
#[derive(Clone)]
pub struct ShellHost {
    clock: Rc<dyn Clock>,
    /// The backend hook every window reads: the host's, a preview, or the
    /// in-memory default that reports no resident backend.
    backend: Rc<dyn BackendHost>,
    /// The hook the host installed, kept while a preview replaces it.
    installed_backend: Option<Rc<dyn BackendHost>>,
    dictation: Option<Rc<dyn crate::dictation_control::DictationControlHost>>,
    preview: Option<PreviewScenario>,
}

impl Global for ShellHost {}

impl ShellHost {
    /// Makes `clock` the time source of every shared view in this process.
    /// Until the host installs a backend hook, windows read an in-memory one
    /// that reports no resident backend.
    pub fn install(cx: &mut App, clock: Rc<dyn Clock>) {
        PLATFORM.get_or_init(|| clock.environment().platform);
        let backend = Rc::new(InMemoryBackend::unattached(clock.clone(), app_version()));
        cx.set_global(Self {
            clock,
            backend,
            installed_backend: None,
            dictation: None,
            preview: None,
        });
    }

    pub fn install_dictation(
        cx: &mut App,
        control: Rc<dyn crate::dictation_control::DictationControlHost>,
    ) {
        cx.global_mut::<Self>().dictation = Some(control);
    }

    pub fn dictation(cx: &App) -> Option<Rc<dyn crate::dictation_control::DictationControlHost>> {
        cx.try_global::<Self>()?.dictation.clone()
    }

    /// Makes `backend` the hook every window reads and controls the resident
    /// backend through. Call after [`ShellHost::install`].
    pub fn install_backend(cx: &mut App, backend: Rc<dyn BackendHost>) {
        let host = cx.global_mut::<Self>();
        host.backend = backend.clone();
        host.installed_backend = Some(backend);
        host.preview = None;
    }

    /// The backend hook windows read now.
    pub fn backend(cx: &App) -> Rc<dyn BackendHost> {
        cx.global::<Self>().backend.clone()
    }

    /// The host installed its own backend hook.
    pub fn backend_installed(cx: &App) -> bool {
        cx.global::<Self>().installed_backend.is_some()
    }

    /// The preview the in-memory hook runs, if any.
    pub fn backend_preview(cx: &App) -> Option<PreviewScenario> {
        cx.global::<Self>().preview
    }

    /// Runs `scenario` on a fresh in-memory hook, or with `None` returns to
    /// the hook the process had before. A host-installed hook is never
    /// replaced.
    pub fn preview_backend(cx: &mut App, scenario: Option<PreviewScenario>) {
        let host = cx.global_mut::<Self>();
        if host.installed_backend.is_some() || host.preview == scenario {
            return;
        }
        host.preview = scenario;
        host.backend = match scenario {
            Some(scenario) => Rc::new(InMemoryBackend::preview(
                scenario,
                host.clock.clone(),
                app_version(),
            )),
            None => Rc::new(InMemoryBackend::unattached(
                host.clock.clone(),
                app_version(),
            )),
        };
    }

    /// The installed clock, for work that outlives the current update
    /// (spawned tasks) and reads time without an app context.
    pub fn clock(cx: &App) -> Rc<dyn Clock> {
        cx.global::<Self>().clock.clone()
    }

    /// The current monotonic tick.
    pub fn now(cx: &App) -> Tick {
        cx.global::<Self>().clock.monotonic()
    }

    /// Wall-clock milliseconds since the Unix epoch.
    pub fn unix_millis(cx: &App) -> i64 {
        cx.global::<Self>().clock.unix_millis()
    }
}

/// The product version, before the host records it (unit tests of views).
fn app_version() -> &'static str {
    crate::product::recorded_version().unwrap_or("0.0.0")
}

/// The wall-clock time `clock` reads, in UTC. Shared UI takes wall time from
/// the host clock, so a host with a frozen clock renders the same labels.
pub fn utc_now(clock: &dyn Clock) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(clock.unix_millis()).unwrap_or_default()
}

/// The wall-clock time `clock` reads, in the local time zone.
pub fn local_now(clock: &dyn Clock) -> chrono::DateTime<chrono::Local> {
    utc_now(clock).with_timezone(&chrono::Local)
}

#[cfg(any(test, feature = "test-support"))]
pub use manual::ManualClock;

#[cfg(any(test, feature = "test-support"))]
mod manual {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    use gpui::App;
    use ui_core::host::{Clock, Environment, HostFuture, Platform, Tick};

    use super::ShellHost;

    /// A clock that moves only when a test advances it, so timing state is
    /// asserted at exact instants instead of by sleeping.
    pub struct ManualClock {
        now: Cell<Tick>,
        unix_millis: Cell<i64>,
    }

    impl Default for ManualClock {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ManualClock {
        pub fn new() -> Self {
            Self {
                now: Cell::new(Tick(0)),
                unix_millis: Cell::new(1_700_000_000_000),
            }
        }

        /// Installs a fresh manual clock as the shell's clock and returns
        /// it for the test to advance.
        pub fn install(cx: &mut App) -> Rc<Self> {
            let clock = Rc::new(Self::new());
            ShellHost::install(cx, clock.clone());
            clock
        }

        pub fn advance(&self, by: Duration) {
            self.now.set(self.now.get().saturating_add(by));
            let millis = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
            self.unix_millis
                .set(self.unix_millis.get().saturating_add(millis));
        }
    }

    impl Clock for ManualClock {
        fn monotonic(&self) -> Tick {
            self.now.get()
        }

        fn unix_millis(&self) -> i64 {
            self.unix_millis.get()
        }

        fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
            if deadline <= self.now.get() {
                Box::pin(futures::future::ready(Ok(())))
            } else {
                Box::pin(futures::future::pending())
            }
        }

        fn environment(&self) -> Environment {
            Environment {
                locale: "en-US".into(),
                timezone: "UTC".into(),
                reduced_motion: false,
                platform: Platform::Mac,
            }
        }

        fn timezone_name(&self, _iana: String, _locale: String) -> HostFuture<Option<String>> {
            Box::pin(futures::future::ready(Ok(None)))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui_core::host::Tick;

    use super::{ManualClock, ShellHost};

    #[gpui::test]
    fn shared_ui_reads_time_from_the_installed_clock(cx: &mut gpui::TestAppContext) {
        let clock = cx.update(ManualClock::install);
        assert_eq!(cx.update(|cx| ShellHost::now(cx)), Tick(0));
        let wall = cx.update(|cx| ShellHost::unix_millis(cx));
        clock.advance(Duration::from_millis(250));
        assert_eq!(cx.update(|cx| ShellHost::now(cx)), Tick(250_000));
        assert_eq!(cx.update(|cx| ShellHost::unix_millis(cx)), wall + 250);
    }
}

#[cfg(test)]
mod wall_time_tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn wall_time_comes_from_the_host_clock() {
        let clock = ManualClock::default();
        let start = utc_now(&clock);
        clock.advance(Duration::from_secs(90));
        assert_eq!((utc_now(&clock) - start).num_seconds(), 90);
        assert_eq!(local_now(&clock).timestamp(), utc_now(&clock).timestamp());
    }
}
