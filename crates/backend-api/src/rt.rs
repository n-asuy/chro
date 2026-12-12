//! The task runtime the service drivers run on.
//!
//! Drivers spawn followers, sleep, time out and wait on channels without
//! naming a concrete executor. The host installs a [`DriverRuntime`] on the
//! thread the drivers run on: a spawner for local (non-`Send`) futures and
//! the portable [`Clock`] every deadline is measured against. The desktop
//! installs a local task set on its services thread; a browser host installs
//! its event loop.
//!
//! Task scopes: every task spawned while a scope's root runs is tracked, and
//! stopping the root (it finishes or is dropped) aborts them, transitively.
//! The session-list driver runs as a scope root, so a backend restart stops
//! its nested followers and one-shot requests instead of leaving them
//! detached against a dead port.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::channel::oneshot as futures_oneshot;
use futures::future::{AbortHandle, Abortable, LocalBoxFuture};
use ui_core::host::{Clock, HostFuture, Tick};

/// Runs futures on the thread that installed the runtime.
pub trait Spawner {
    fn spawn_local(&self, future: LocalBoxFuture<'static, ()>);
    /// Deterministic UI schedulers drive all services on their test thread.
    fn is_deterministic(&self) -> bool {
        false
    }
}

/// What the drivers on one thread run on.
#[derive(Clone)]
pub struct DriverRuntime {
    spawner: Rc<dyn Spawner>,
    clock: Rc<dyn Clock>,
}

impl DriverRuntime {
    pub fn new(spawner: Rc<dyn Spawner>, clock: Rc<dyn Clock>) -> Self {
        Self { spawner, clock }
    }
}

thread_local! {
    static RUNTIME: RefCell<Option<DriverRuntime>> = const { RefCell::new(None) };
    static SCOPE: RefCell<Option<Rc<Scope>>> = const { RefCell::new(None) };
}

/// Restores the previously installed runtime when dropped.
#[must_use = "the runtime stays installed only while the guard lives"]
pub struct InstallGuard {
    previous: Option<DriverRuntime>,
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        RUNTIME.with(|runtime| *runtime.borrow_mut() = previous);
    }
}

/// Makes `runtime` the drivers' runtime on this thread while the guard lives.
pub fn install(runtime: DriverRuntime) -> InstallGuard {
    let previous = RUNTIME.with(|current| current.borrow_mut().replace(runtime));
    InstallGuard { previous }
}

/// Makes `runtime` the drivers' runtime for the rest of this thread's life,
/// unless one is installed already: a UI thread whose windows each start
/// drivers keeps the first window's runtime.
pub fn install_on_thread(runtime: DriverRuntime) {
    RUNTIME.with(|current| {
        current.borrow_mut().get_or_insert(runtime);
    });
}

fn current() -> DriverRuntime {
    RUNTIME.with(|runtime| {
        runtime
            .borrow()
            .clone()
            .expect("service drivers run on a thread with an installed DriverRuntime")
    })
}

pub fn is_deterministic() -> bool {
    current().spawner.is_deterministic()
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

/// The tasks spawned inside one scope root.
#[derive(Default)]
struct Scope {
    tasks: RefCell<Vec<(AbortHandle, Rc<Cell<bool>>)>>,
}

impl Scope {
    fn track(&self, handle: AbortHandle, finished: Rc<Cell<bool>>) {
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|(_, finished)| !finished.get());
        tasks.push((handle, finished));
    }

    fn abort_all(&self) {
        let tasks = std::mem::take(&mut *self.tasks.borrow_mut());
        for (handle, _) in tasks {
            handle.abort();
        }
    }
}

struct AbortScopeOnDrop(Rc<Scope>);

impl Drop for AbortScopeOnDrop {
    fn drop(&mut self) {
        self.0.abort_all();
    }
}

/// Polls `inner` with `scope` as the current scope, so tasks it spawns join
/// that scope.
struct Scoped<F> {
    scope: Option<Rc<Scope>>,
    inner: Pin<Box<F>>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let scope = self.scope.clone();
        let previous = SCOPE.with(|current| current.replace(scope));
        let result = self.inner.as_mut().poll(cx);
        SCOPE.with(|current| *current.borrow_mut() = previous);
        result
    }
}

/// Run `future` as the root of a task scope. When it finishes or is dropped,
/// every task spawned inside it (transitively) is aborted.
pub async fn run_scoped<F: Future>(future: F) -> F::Output {
    let scope = Rc::new(Scope::default());
    let _abort = AbortScopeOnDrop(scope.clone());
    Scoped {
        scope: Some(scope),
        inner: Box::pin(future),
    }
    .await
}

/// A task that roots its own scope; see [`spawn_scope`].
pub struct ScopeHandle {
    root: JoinHandle<()>,
    scope: Rc<Scope>,
}

impl ScopeHandle {
    /// Stops the task and every task it spawned, transitively. None of them
    /// runs again after this returns, even one already woken.
    pub fn abort(&self) {
        self.scope.abort_all();
        self.root.abort();
    }

    pub fn is_finished(&self) -> bool {
        self.root.is_finished()
    }
}

/// Start a process-lifetime service that is not cancelled with the current
/// window/follower scope. Its own owner must supply a shutdown condition.
pub fn spawn_detached<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
    F::Output: 'static,
{
    let previous = SCOPE.with(|scope| scope.replace(None));
    let handle = spawn(future);
    SCOPE.with(|scope| *scope.borrow_mut() = previous);
    handle
}

/// Spawns `future` as the root of a scope that [`ScopeHandle::abort`] stops
/// at once. Unlike aborting a [`run_scoped`] task, which reaches the tasks it
/// spawned only once the root is polled again, no task of the scope can act
/// between the abort and that poll.
pub fn spawn_scope<F>(future: F) -> ScopeHandle
where
    F: Future<Output = ()> + 'static,
{
    let scope = Rc::new(Scope::default());
    let owned = scope.clone();
    let root = spawn(async move {
        let _abort = AbortScopeOnDrop(owned.clone());
        Scoped {
            scope: Some(owned),
            inner: Box::pin(future),
        }
        .await
    });
    ScopeHandle { root, scope }
}

/// Why a task produced no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinError {
    cancelled: bool,
}

impl JoinError {
    /// The task was aborted; otherwise it panicked.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.cancelled {
            f.write_str("task was cancelled")
        } else {
            f.write_str("task panicked")
        }
    }
}

impl std::error::Error for JoinError {}

/// A spawned task. Dropping the handle detaches the task; [`abort`] stops it.
///
/// [`abort`]: JoinHandle::abort
pub struct JoinHandle<T> {
    result: futures_oneshot::Receiver<T>,
    abort: AbortHandle,
    finished: Rc<Cell<bool>>,
}

impl<T> JoinHandle<T> {
    pub fn abort(&self) {
        self.abort.abort();
    }

    /// The task has stopped, with a value or by being aborted.
    pub fn is_finished(&self) -> bool {
        self.finished.get()
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.result).poll(cx) {
            Poll::Ready(Ok(value)) => Poll::Ready(Ok(value)),
            Poll::Ready(Err(futures_oneshot::Canceled)) => Poll::Ready(Err(JoinError {
                cancelled: self.abort.is_aborted(),
            })),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Spawn onto the installed runtime. Inside a scope the task joins it.
pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
    F::Output: 'static,
{
    let scope = SCOPE.with(|current| current.borrow().clone());
    let (abort, registration) = AbortHandle::new_pair();
    let (sender, result) = futures_oneshot::channel();
    let finished = Rc::new(Cell::new(false));
    if let Some(scope) = &scope {
        scope.track(abort.clone(), finished.clone());
    }
    let task = Abortable::new(
        Scoped {
            scope,
            inner: Box::pin(future),
        },
        registration,
    );
    let done = MarkFinished(finished.clone());
    current().spawner.spawn_local(Box::pin(async move {
        let _done = done;
        if let Ok(value) = task.await {
            let _ = sender.send(value);
        }
    }));
    JoinHandle {
        result,
        abort,
        finished,
    }
}

/// Marks the task finished however its future ends, including a panic.
struct MarkFinished(Rc<Cell<bool>>);

impl Drop for MarkFinished {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

/// `future` while `enabled`, otherwise a future that never completes: a
/// select branch that is switched off.
pub async fn gate<F: Future>(enabled: bool, future: F) -> F::Output {
    if enabled {
        future.await
    } else {
        std::future::pending().await
    }
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

pub mod time {
    use super::*;

    /// The current tick of the installed clock.
    pub fn now() -> Tick {
        current().clock.monotonic()
    }

    /// Completes at its deadline. Unlike a bare clock future it can be moved
    /// to a new deadline in place.
    pub struct Sleep {
        deadline: Tick,
        timer: HostFuture<()>,
        clock: Rc<dyn Clock>,
        elapsed: bool,
    }

    impl Sleep {
        pub fn deadline(&self) -> Tick {
            self.deadline
        }

        /// Wait for `deadline` instead.
        pub fn reset(&mut self, deadline: Tick) {
            self.deadline = deadline;
            self.timer = self.clock.sleep_until(deadline);
            self.elapsed = false;
        }
    }

    impl Future for Sleep {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            // An elapsed sleep stays elapsed until it is reset. A timer the
            // clock can no longer serve has nothing left to wait for; ending
            // the sleep keeps its owner from hanging.
            if self.elapsed {
                return Poll::Ready(());
            }
            let result = self.timer.as_mut().poll(cx).map(|_| ());
            self.elapsed = result.is_ready();
            result
        }
    }

    impl futures::future::FusedFuture for Sleep {
        fn is_terminated(&self) -> bool {
            false
        }
    }

    pub fn sleep_until(deadline: Tick) -> Sleep {
        let clock = current().clock;
        Sleep {
            deadline,
            timer: clock.sleep_until(deadline),
            clock,
            elapsed: false,
        }
    }

    /// The wall-clock time on the runtime's clock.
    pub fn utc_now() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp_millis(super::current().clock.unix_millis())
            .unwrap_or_default()
    }

    pub fn sleep(duration: Duration) -> Sleep {
        sleep_until(now().saturating_add(duration))
    }

    /// The deadline passed before the future completed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Elapsed;

    impl fmt::Display for Elapsed {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("deadline has elapsed")
        }
    }

    impl std::error::Error for Elapsed {}

    /// `future`'s output, or [`Elapsed`] once `duration` passes first.
    pub async fn timeout<F: Future>(duration: Duration, future: F) -> Result<F::Output, Elapsed> {
        let deadline = sleep(duration);
        let future = std::pin::pin!(future);
        match futures::future::select(future, deadline).await {
            futures::future::Either::Left((output, _)) => Ok(output),
            futures::future::Either::Right(((), _)) => Err(Elapsed),
        }
    }

    /// What an interval does after a tick was late.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MissedTickBehavior {
        /// Fire the missed ticks back to back until caught up.
        Burst,
        /// Restart the period from the late tick.
        Delay,
    }

    /// A tick fired this much after its schedule still counts as on time.
    const LATE_TICK_TOLERANCE: Duration = Duration::from_millis(5);

    /// Ticks once immediately and then every `period`.
    pub struct Interval {
        period: Duration,
        next: Tick,
        behavior: MissedTickBehavior,
        sleep: Option<Sleep>,
    }

    pub fn interval(period: Duration) -> Interval {
        assert!(!period.is_zero(), "an interval needs a non-zero period");
        Interval {
            period,
            next: now(),
            behavior: MissedTickBehavior::Burst,
            sleep: None,
        }
    }

    impl Interval {
        pub fn set_missed_tick_behavior(&mut self, behavior: MissedTickBehavior) {
            self.behavior = behavior;
        }

        /// Waits for the next tick and returns its scheduled time.
        pub async fn tick(&mut self) -> Tick {
            let scheduled = self.next;
            if now() < scheduled {
                // Kept across calls: a tick dropped by a losing select branch
                // resumes the same timer on the next call.
                if self.sleep.as_ref().map(Sleep::deadline) != Some(scheduled) {
                    self.sleep = Some(sleep_until(scheduled));
                }
                if let Some(sleep) = self.sleep.as_mut() {
                    sleep.await;
                }
            }
            self.sleep = None;
            let fired = now();
            let late = fired.saturating_duration_since(scheduled) > LATE_TICK_TOLERANCE;
            self.next = match self.behavior {
                MissedTickBehavior::Delay if late => fired.saturating_add(self.period),
                MissedTickBehavior::Burst | MissedTickBehavior::Delay => {
                    scheduled.saturating_add(self.period)
                }
            };
            scheduled
        }
    }
}

// ---------------------------------------------------------------------------
// Synchronization
// ---------------------------------------------------------------------------

pub mod sync {
    use std::sync::atomic::{AtomicBool, Ordering};

    pub use async_lock::Semaphore;
    pub use futures::channel::oneshot;

    /// Wakes one waiter. A notification with nobody waiting is kept as a
    /// single permit for the next waiter, so bursts coalesce. Shared across
    /// threads: the UI thread waits on what the services thread signals.
    #[derive(Default)]
    pub struct Notify {
        permit: AtomicBool,
        event: event_listener::Event,
    }

    impl Notify {
        pub fn notify_one(&self) {
            self.permit.store(true, Ordering::Release);
            self.event.notify(1);
        }

        /// Completes once a permit is available, consuming it.
        pub async fn notified(&self) {
            loop {
                if self.permit.swap(false, Ordering::AcqRel) {
                    return;
                }
                let listener = self.event.listen();
                if self.permit.swap(false, Ordering::AcqRel) {
                    return;
                }
                listener.await;
            }
        }
    }

    /// Unbounded multi-producer channel with the receive/send shape the
    /// drivers use.
    pub mod mpsc {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        use futures::StreamExt as _;

        #[derive(Debug)]
        pub struct SendError<T>(pub T);

        /// Whether the receiving half still exists, observable by senders.
        #[derive(Default)]
        struct ReceiverState {
            dropped: AtomicBool,
            event: event_listener::Event,
        }

        pub struct UnboundedSender<T> {
            sender: futures::channel::mpsc::UnboundedSender<T>,
            receiver: Arc<ReceiverState>,
        }

        impl<T> Clone for UnboundedSender<T> {
            fn clone(&self) -> Self {
                Self {
                    sender: self.sender.clone(),
                    receiver: self.receiver.clone(),
                }
            }
        }

        impl<T> UnboundedSender<T> {
            pub fn send(&self, value: T) -> Result<(), SendError<T>> {
                self.sender
                    .unbounded_send(value)
                    .map_err(|error| SendError(error.into_inner()))
            }

            /// Completes once the receiver is dropped.
            pub async fn closed(&self) {
                loop {
                    if self.receiver.dropped.load(Ordering::Acquire) {
                        return;
                    }
                    let listener = self.receiver.event.listen();
                    if self.receiver.dropped.load(Ordering::Acquire) {
                        return;
                    }
                    listener.await;
                }
            }
        }

        pub struct UnboundedReceiver<T> {
            receiver: futures::channel::mpsc::UnboundedReceiver<T>,
            state: Arc<ReceiverState>,
        }

        impl<T> Drop for UnboundedReceiver<T> {
            fn drop(&mut self) {
                self.receiver.close();
                self.state.dropped.store(true, Ordering::Release);
                self.state.event.notify(usize::MAX);
            }
        }

        impl<T> UnboundedReceiver<T> {
            /// The next value, or `None` once every sender is gone and the
            /// queue is drained.
            pub async fn recv(&mut self) -> Option<T> {
                self.receiver.next().await
            }
        }

        impl<T> futures::Stream for UnboundedReceiver<T> {
            type Item = T;

            fn poll_next(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<T>> {
                self.receiver.poll_next_unpin(cx)
            }
        }

        pub fn unbounded_channel<T>() -> (UnboundedSender<T>, UnboundedReceiver<T>) {
            let (sender, receiver) = futures::channel::mpsc::unbounded();
            let state = Arc::new(ReceiverState::default());
            (
                UnboundedSender {
                    sender,
                    receiver: state.clone(),
                },
                UnboundedReceiver { receiver, state },
            )
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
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

    use super::{DriverRuntime, Spawner};

    struct PoolSpawner(LocalSpawner);

    impl Spawner for PoolSpawner {
        fn spawn_local(&self, future: LocalBoxFuture<'static, ()>) {
            self.0
                .spawn_local(future)
                .expect("the test pool accepts tasks while it lives");
        }
    }

    /// A pending timer: its deadline and whom to wake.
    type Timer = (Tick, oneshot::Sender<Result<(), HostError>>);

    /// A clock whose timers fire when the test advances past them.
    pub(crate) struct SteppedClock {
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
        pub(crate) fn advance(&self, by: Duration) {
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
    pub(crate) struct TokioClock {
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
    pub(crate) fn install_tokio() -> super::InstallGuard {
        super::install(DriverRuntime::new(
            Rc::new(TokioLocalSpawner),
            Rc::new(TokioClock {
                origin: ::tokio::time::Instant::now(),
            }),
        ))
    }

    /// A pool and stepped clock installed as this thread's driver runtime.
    pub(crate) struct TestRuntime {
        pub(crate) pool: LocalPool,
        pub(crate) clock: Rc<SteppedClock>,
        _guard: super::InstallGuard,
    }

    impl TestRuntime {
        pub(crate) fn new() -> Self {
            let pool = LocalPool::new();
            let clock = Rc::new(SteppedClock::default());
            let guard = super::install(DriverRuntime::new(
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
        pub(crate) fn settle(&mut self) {
            self.pool.run_until_stalled();
        }

        /// Moves the clock forward and lets the woken tasks run.
        pub(crate) fn advance(&mut self, by: Duration) {
            self.clock.advance(by);
            self.settle();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    use ui_core::host::Tick;

    use super::testing::TestRuntime;
    use super::time::{self, MissedTickBehavior};
    use super::*;

    /// Counts the futures handed to it and drops them.
    struct CountingSpawner(Rc<Cell<u32>>);

    impl Spawner for CountingSpawner {
        fn spawn_local(&self, _future: futures::future::LocalBoxFuture<'static, ()>) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn a_thread_keeps_the_first_runtime_installed_for_its_life() {
        std::thread::spawn(|| {
            let first = Rc::new(Cell::new(0));
            let second = Rc::new(Cell::new(0));
            let clock = Rc::new(super::testing::SteppedClock::default());
            install_on_thread(DriverRuntime::new(
                Rc::new(CountingSpawner(first.clone())),
                clock.clone(),
            ));
            install_on_thread(DriverRuntime::new(
                Rc::new(CountingSpawner(second.clone())),
                clock,
            ));
            drop(spawn(async {}));
            assert_eq!((first.get(), second.get()), (1, 0));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn stopping_a_scope_aborts_nested_tasks_transitively() {
        let mut runtime = TestRuntime::new();
        let dropped = Rc::new(Cell::new(0));
        struct DropProbe(Rc<Cell<u32>>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let probes = dropped.clone();
        let root = spawn(run_scoped(async move {
            let inner = probes.clone();
            spawn(async move {
                let _probe = DropProbe(inner.clone());
                spawn(async move {
                    let _probe = DropProbe(inner);
                    std::future::pending::<()>().await;
                });
                std::future::pending::<()>().await;
            });
            std::future::pending::<()>().await;
        }));
        runtime.settle();
        assert_eq!(dropped.get(), 0);
        root.abort();
        runtime.settle();
        assert_eq!(dropped.get(), 2, "nested tasks stayed detached");
        assert!(root.is_finished());
    }

    #[test]
    fn an_aborted_scope_runs_none_of_its_tasks_again_even_when_woken_first() {
        let mut runtime = TestRuntime::new();
        let gate = Rc::new(sync::Notify::default());
        let runs = Rc::new(Cell::new(0));
        let (child_gate, child_runs) = (gate.clone(), runs.clone());
        let scope = spawn_scope(async move {
            spawn(async move {
                loop {
                    child_gate.notified().await;
                    child_runs.set(child_runs.get() + 1);
                }
            });
            std::future::pending::<()>().await;
        });
        runtime.settle();
        gate.notify_one();
        runtime.settle();
        assert_eq!(runs.get(), 1);

        gate.notify_one();
        scope.abort();
        runtime.settle();
        assert_eq!(
            runs.get(),
            1,
            "a woken task ran after its scope was aborted"
        );
        assert!(scope.is_finished());
    }

    #[test]
    fn spawning_outside_a_scope_is_untracked_and_returns_its_value() {
        let mut runtime = TestRuntime::new();
        let value = Rc::new(RefCell::new(None));
        let slot = value.clone();
        spawn(async move {
            let result = spawn(async { 7 }).await;
            *slot.borrow_mut() = Some(result);
        });
        runtime.settle();
        assert_eq!(*value.borrow(), Some(Ok(7)));
    }

    #[test]
    fn an_aborted_task_reports_cancellation() {
        let mut runtime = TestRuntime::new();
        let task = spawn(std::future::pending::<()>());
        task.abort();
        let outcome = Rc::new(RefCell::new(None));
        let slot = outcome.clone();
        spawn(async move {
            *slot.borrow_mut() = Some(task.await);
        });
        runtime.settle();
        let error = outcome.borrow_mut().take().unwrap().unwrap_err();
        assert!(error.is_cancelled());
    }

    #[test]
    fn sleeps_and_timeouts_follow_the_installed_clock() {
        let mut runtime = TestRuntime::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        spawn(async move {
            time::sleep(Duration::from_millis(100)).await;
            log.borrow_mut().push("slept");
            let late = time::timeout(Duration::from_millis(50), std::future::pending::<()>()).await;
            log.borrow_mut()
                .push(if late.is_err() { "timed out" } else { "done" });
            let ready = time::timeout(Duration::from_millis(50), async { 3 }).await;
            assert_eq!(ready, Ok(3));
            log.borrow_mut().push("ready");
        });
        runtime.settle();
        assert!(events.borrow().is_empty());
        runtime.advance(Duration::from_millis(99));
        assert!(events.borrow().is_empty());
        runtime.advance(Duration::from_millis(1));
        assert_eq!(*events.borrow(), ["slept"]);
        runtime.advance(Duration::from_millis(50));
        assert_eq!(*events.borrow(), ["slept", "timed out", "ready"]);
    }

    #[test]
    fn a_reset_sleep_waits_for_its_new_deadline() {
        let mut runtime = TestRuntime::new();
        let woke = Rc::new(Cell::new(false));
        let flag = woke.clone();
        spawn(async move {
            let mut sleep = time::sleep(Duration::from_secs(86_400));
            sleep.reset(time::now().saturating_add(Duration::from_millis(300)));
            (&mut sleep).await;
            flag.set(true);
        });
        runtime.settle();
        runtime.advance(Duration::from_millis(299));
        assert!(!woke.get());
        runtime.advance(Duration::from_millis(1));
        assert!(woke.get());
    }

    #[test]
    fn intervals_tick_at_once_then_per_period_and_delay_after_a_late_tick() {
        let mut runtime = TestRuntime::new();
        let ticks = Rc::new(RefCell::new(Vec::new()));
        let log = ticks.clone();
        let gate = Rc::new(sync::Notify::default());
        let held = gate.clone();
        spawn(async move {
            let mut interval = time::interval(Duration::from_millis(200));
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                log.borrow_mut().push(time::now());
                if log.borrow().len() == 2 {
                    // Busy past the next tick.
                    held.notified().await;
                }
            }
        });
        runtime.settle();
        assert_eq!(*ticks.borrow(), [Tick(0)]);
        runtime.advance(Duration::from_millis(200));
        assert_eq!(*ticks.borrow(), [Tick(0), Tick(200_000)]);
        runtime.advance(Duration::from_millis(250));
        gate.notify_one();
        runtime.settle();
        // Late by 50 ms: fires now and restarts the period from here.
        assert_eq!(ticks.borrow().len(), 3);
        assert_eq!(ticks.borrow()[2], Tick(450_000));
        runtime.advance(Duration::from_millis(199));
        assert_eq!(ticks.borrow().len(), 3);
        runtime.advance(Duration::from_millis(1));
        assert_eq!(ticks.borrow().len(), 4);
    }

    #[test]
    fn notify_keeps_one_permit_for_a_later_waiter() {
        let mut runtime = TestRuntime::new();
        let notify = Arc::new(sync::Notify::default());
        notify.notify_one();
        notify.notify_one();
        let woke = Rc::new(Cell::new(0));
        let count = woke.clone();
        let waiter = notify.clone();
        spawn(async move {
            waiter.notified().await;
            count.set(count.get() + 1);
            waiter.notified().await;
            count.set(count.get() + 1);
        });
        runtime.settle();
        assert_eq!(woke.get(), 1, "bursts coalesce into one permit");
        notify.notify_one();
        runtime.settle();
        assert_eq!(woke.get(), 2);
    }

    #[test]
    fn a_sender_observes_the_receiver_going_away() {
        let mut runtime = TestRuntime::new();
        let (sender, receiver) = sync::mpsc::unbounded_channel::<u8>();
        let closed = Rc::new(Cell::new(false));
        let flag = closed.clone();
        spawn(async move {
            sender.closed().await;
            assert!(sender.send(1).is_err());
            flag.set(true);
        });
        runtime.settle();
        assert!(!closed.get());
        drop(receiver);
        runtime.settle();
        assert!(closed.get());
    }

    #[test]
    fn unbounded_channels_report_closure() {
        let mut runtime = TestRuntime::new();
        let (sender, mut receiver) = sync::mpsc::unbounded_channel();
        sender.send(1).unwrap();
        drop(sender);
        let received = Rc::new(RefCell::new(Vec::new()));
        let log = received.clone();
        spawn(async move {
            while let Some(value) = receiver.recv().await {
                log.borrow_mut().push(value);
            }
            log.borrow_mut().push(-1);
        });
        runtime.settle();
        assert_eq!(*received.borrow(), [1, -1]);
    }
}
