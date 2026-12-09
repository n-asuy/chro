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
}

impl Global for ShellHost {}

impl ShellHost {
    /// Makes `clock` the time source of every shared view in this process.
    pub fn install(cx: &mut App, clock: Rc<dyn Clock>) {
        PLATFORM.get_or_init(|| clock.environment().platform);
        cx.set_global(Self { clock });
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
