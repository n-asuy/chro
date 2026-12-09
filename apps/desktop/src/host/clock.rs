//! Desktop clock: monotonic ticks from the process's own `Instant` origin,
//! wall time from the system clock, timers on one shared timer thread, and
//! the locale, time zone and motion preference the operating system reports.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::channel::oneshot;
use ui_core::host::{Clock, Environment, HostError, HostFuture, Platform, Tick};

use super::{automations::zone_name, motion};

#[derive(Clone)]
pub(crate) struct DesktopClock {
    origin: Instant,
    timers: Arc<TimerQueue>,
}

impl DesktopClock {
    /// A clock whose tick zero is `origin`; the entry point passes the
    /// instant the process started.
    pub(crate) fn new(origin: Instant) -> Self {
        Self {
            origin,
            timers: TimerQueue::shared(),
        }
    }

    fn instant(&self, tick: Tick) -> Option<Instant> {
        self.origin.checked_add(Duration::from_micros(tick.0))
    }
}

impl Clock for DesktopClock {
    fn monotonic(&self) -> Tick {
        let micros = self.origin.elapsed().as_micros();
        Tick(u64::try_from(micros).unwrap_or(u64::MAX))
    }

    fn unix_millis(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
        }
    }

    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        if deadline <= self.monotonic() {
            return Box::pin(futures::future::ready(Ok(())));
        }
        // A deadline past the representable range never fires; the caller
        // still cancels it by dropping the future.
        let Some(at) = self.instant(deadline) else {
            return Box::pin(futures::future::pending());
        };
        let (timer, receiver) = self.timers.schedule(at);
        Box::pin(async move {
            let _timer = timer;
            receiver.await.unwrap_or(Err(HostError::Cancelled))
        })
    }

    fn environment(&self) -> Environment {
        Environment {
            locale: system_locale(),
            timezone: system_timezone(),
            reduced_motion: motion::system_prefers_reduced_motion(),
            platform: platform(),
        }
    }

    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>> {
        Box::pin(futures::future::ready(Ok(zone_name::generic_name(
            &iana, &locale,
        ))))
    }
}

/// The user's preferred locale as a BCP 47 tag, `en-US` when the system
/// reports none.
fn system_locale() -> String {
    sys_locale::get_locale()
        .map(|locale| locale.replace('_', "-"))
        .filter(|locale| !locale.is_empty())
        .unwrap_or_else(|| "en-US".to_owned())
}

/// The machine's IANA zone when the bundled database knows it, else UTC.
fn system_timezone() -> String {
    zone_name::system_timezone()
        .filter(|name| name.parse::<chrono_tz::Tz>().is_ok())
        .unwrap_or_else(|| "UTC".to_owned())
}

const fn platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Mac
    } else if cfg!(target_os = "windows") {
        Platform::Windows
    } else {
        Platform::Linux
    }
}

type Waiter = oneshot::Sender<Result<(), HostError>>;

/// Deadlines ordered by time, served by one thread that sleeps until the
/// earliest. Dropping a [`Timer`] removes its entry, so a cancelled sleep
/// holds nothing.
struct TimerQueue {
    state: Mutex<TimerState>,
    changed: Condvar,
}

#[derive(Default)]
struct TimerState {
    next_id: u64,
    waiters: BTreeMap<(Instant, u64), Waiter>,
}

struct Timer {
    queue: Arc<TimerQueue>,
    key: (Instant, u64),
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.queue.lock().waiters.remove(&self.key);
    }
}

impl TimerQueue {
    fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<TimerQueue>> = OnceLock::new();
        SHARED
            .get_or_init(|| {
                let queue = Arc::new(TimerQueue {
                    state: Mutex::new(TimerState::default()),
                    changed: Condvar::new(),
                });
                let worker = queue.clone();
                std::thread::Builder::new()
                    .name("chro-host-timers".into())
                    .spawn(move || worker.run())
                    .expect("spawn host timer thread");
                queue
            })
            .clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TimerState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn schedule(
        self: &Arc<Self>,
        at: Instant,
    ) -> (Timer, oneshot::Receiver<Result<(), HostError>>) {
        let (waiter, receiver) = oneshot::channel();
        let key = {
            let mut state = self.lock();
            state.next_id += 1;
            let key = (at, state.next_id);
            state.waiters.insert(key, waiter);
            key
        };
        self.changed.notify_one();
        (
            Timer {
                queue: self.clone(),
                key,
            },
            receiver,
        )
    }

    fn run(&self) {
        let mut state = self.lock();
        loop {
            let now = Instant::now();
            while let Some(entry) = state.waiters.first_entry() {
                if entry.key().0 > now {
                    break;
                }
                let _ = entry.remove().send(Ok(()));
            }
            state = match state.waiters.keys().next().map(|(at, _)| *at) {
                Some(at) => {
                    self.changed
                        .wait_timeout(state, at.saturating_duration_since(now))
                        .unwrap_or_else(|error| error.into_inner())
                        .0
                }
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use ui_core::host::contract_tests;

    use super::*;

    #[test]
    fn the_machine_zone_is_a_known_zone() {
        assert!(system_timezone().parse::<chrono_tz::Tz>().is_ok());
    }

    #[test]
    fn desktop_clock_passes_the_host_contract() {
        let clock = DesktopClock::new(Instant::now());
        futures::executor::block_on(contract_tests::clock_reads(&clock));
        futures::executor::block_on(contract_tests::clock_sleep_until(&clock, |_| {}));
    }

    #[test]
    fn ticks_count_microseconds_from_the_given_origin() {
        let origin = Instant::now() - Duration::from_secs(2);
        let clock = DesktopClock::new(origin);
        assert!(clock.monotonic() >= Tick(2_000_000));
    }

    #[test]
    fn dropping_a_sleep_removes_its_timer() {
        let clock = DesktopClock::new(Instant::now());
        let far = clock.monotonic().saturating_add(Duration::from_secs(3600));
        let sleep = clock.sleep_until(far);
        let pending = |clock: &DesktopClock| {
            clock
                .timers
                .lock()
                .waiters
                .keys()
                .filter(|(at, _)| Some(*at) == clock.instant(far))
                .count()
        };
        assert_eq!(pending(&clock), 1);
        drop(sleep);
        assert_eq!(pending(&clock), 0);
    }

    #[test]
    fn timers_fire_in_deadline_order() {
        let clock = DesktopClock::new(Instant::now());
        let now = clock.monotonic();
        let late = clock.sleep_until(now.saturating_add(Duration::from_millis(30)));
        let early = clock.sleep_until(now.saturating_add(Duration::from_millis(10)));
        assert_eq!(block_on(early), Ok(()));
        assert!(clock.monotonic() >= now.saturating_add(Duration::from_millis(10)));
        assert_eq!(block_on(late), Ok(()));
        assert!(clock.monotonic() >= now.saturating_add(Duration::from_millis(30)));
    }

    #[test]
    fn the_environment_reports_a_known_zone_and_this_platform() {
        let environment = DesktopClock::new(Instant::now()).environment();
        assert!(environment.timezone.parse::<chrono_tz::Tz>().is_ok());
        assert_eq!(environment.platform, platform());
        assert!(!environment.locale.contains('_'));
    }

    #[gpui::test]
    fn the_desktop_clock_counts_up_from_installation(cx: &mut gpui::TestAppContext) {
        let clock = DesktopClock::new(Instant::now());
        cx.update(|cx| ::shell::shell::host::ShellHost::install(cx, std::rc::Rc::new(clock)));
        let first = cx.update(|cx| ::shell::shell::host::ShellHost::now(cx));
        std::thread::sleep(Duration::from_millis(2));
        assert!(cx.update(|cx| ::shell::shell::host::ShellHost::now(cx)) > first);
    }
}
