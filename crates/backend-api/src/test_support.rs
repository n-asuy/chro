//! A deterministic runtime for driver tests: a local pool and a clock
//! that moves only when the test advances it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use futures::channel::oneshot;
use futures::executor::{LocalPool, LocalSpawner};
use futures::future::LocalBoxFuture;
use futures::task::LocalSpawnExt as _;
use ui_core::host::{Clock, Environment, HostError, HostFuture, Platform, Tick};

use crate::rt::{DriverRuntime, Spawner};

struct PoolSpawner(LocalSpawner);

impl Spawner for PoolSpawner {
    fn is_deterministic(&self) -> bool {
        true
    }
    fn spawn_local(&self, future: LocalBoxFuture<'static, ()>) {
        self.0
            .spawn_local(future)
            .expect("the test pool accepts tasks while it lives");
    }
}

/// A pending timer: its deadline and whom to wake.
type Timer = (Tick, oneshot::Sender<Result<(), HostError>>);

/// A clock whose timers fire when the test advances past them.
pub struct SteppedClock {
    now: Cell<Tick>,
    timers: RefCell<Vec<Timer>>,
}

impl Default for SteppedClock {
    fn default() -> Self {
        Self {
            now: Cell::new(Tick(0)),
            timers: RefCell::default(),
        }
    }
}

impl SteppedClock {
    pub fn advance(&self, by: Duration) {
        let now = self.now.get().saturating_add(by);
        self.now.set(now);
        let mut timers = self.timers.borrow_mut();
        let (due, waiting) = std::mem::take(&mut *timers)
            .into_iter()
            .partition::<Vec<_>, _>(|(deadline, _)| *deadline <= now);
        *timers = waiting;
        drop(timers);
        for (_, waiter) in due {
            let _ = waiter.send(Ok(()));
        }
    }
}

impl Clock for SteppedClock {
    fn monotonic(&self) -> Tick {
        self.now.get()
    }

    fn unix_millis(&self) -> i64 {
        1_700_000_000_000 + i64::try_from(self.now.get().0 / 1_000).unwrap_or(i64::MAX)
    }

    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        if deadline <= self.now.get() {
            return Box::pin(futures::future::ready(Ok(())));
        }
        let (sender, receiver) = oneshot::channel();
        self.timers.borrow_mut().push((deadline, sender));
        Box::pin(async move { receiver.await.unwrap_or(Err(HostError::Cancelled)) })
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

/// Tokio's clock as a host clock, so tests running drivers on a paused
/// Tokio runtime move driver deadlines with `tokio::time::advance`.
pub struct TokioClock {
    origin: ::tokio::time::Instant,
}

impl Clock for TokioClock {
    fn monotonic(&self) -> Tick {
        Tick(u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX))
    }

    fn unix_millis(&self) -> i64 {
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
    }

    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        let at = self.origin + Duration::from_micros(deadline.0);
        Box::pin(async move {
            ::tokio::time::sleep_until(at).await;
            Ok(())
        })
    }

    fn environment(&self) -> Environment {
        SteppedClock::default().environment()
    }

    fn timezone_name(&self, _iana: String, _locale: String) -> HostFuture<Option<String>> {
        Box::pin(futures::future::ready(Ok(None)))
    }
}

struct TokioLocalSpawner;

impl Spawner for TokioLocalSpawner {
    fn spawn_local(&self, future: LocalBoxFuture<'static, ()>) {
        ::tokio::task::spawn_local(future);
    }
}

/// Installs Tokio's local task set and clock as the driver runtime. Call
/// it inside a `LocalSet` on a Tokio runtime.
pub fn install_tokio() -> crate::rt::InstallGuard {
    crate::rt::install(DriverRuntime::new(
        Rc::new(TokioLocalSpawner),
        Rc::new(TokioClock {
            origin: ::tokio::time::Instant::now(),
        }),
    ))
}

/// A pool and stepped clock installed as this thread's driver runtime.
pub struct TestRuntime {
    pub pool: LocalPool,
    pub clock: Rc<SteppedClock>,
    _guard: crate::rt::InstallGuard,
}

impl TestRuntime {
    pub fn new() -> Self {
        let pool = LocalPool::new();
        let clock = Rc::new(SteppedClock::default());
        let guard = crate::rt::install(DriverRuntime::new(
            Rc::new(PoolSpawner(pool.spawner())),
            clock.clone(),
        ));
        Self {
            pool,
            clock,
            _guard: guard,
        }
    }

    /// Runs every task until none can make progress.
    pub fn settle(&mut self) {
        self.pool.run_until_stalled();
    }

    /// Moves the clock forward and lets the woken tasks run.
    pub fn advance(&mut self, by: Duration) {
        self.clock.advance(by);
        self.settle();
    }
}

impl Default for TestRuntime {
    fn default() -> Self {
        Self::new()
    }
}
