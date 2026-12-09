//! Opt-in UI callback CPU accounting. Scopes include the App update/flush
//! boundary, and nested scopes expose exclusive cost without double counting.
use std::{cell::RefCell, collections::BTreeMap, marker::PhantomData, rc::Rc, sync::OnceLock};

use ui_core::host::Tick;

use super::TimeSource;

/// The host's thread CPU clock and wall clock, and how much it profiles:
/// 0 nothing, 1 callback scopes, 2 their details. Unset means nothing.
struct Probe {
    level: u8,
    thread_cpu_ns: fn() -> Option<u64>,
    wall: TimeSource,
}

static PROBE: OnceLock<Probe> = OnceLock::new();

/// Installs the host's clocks for callback profiling at `level`; the first
/// install wins.
pub fn install(level: u8, thread_cpu_ns: fn() -> Option<u64>, wall: TimeSource) {
    let _ = PROBE.set(Probe {
        level,
        thread_cpu_ns,
        wall,
    });
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub(crate) struct Counter {
    pub calls: u64,
    pub inclusive_cpu_ns: u64,
    pub exclusive_cpu_ns: u64,
    pub wall_ns: u64,
    pub clock_failures: u64,
}
#[derive(Default)]
struct Recorder {
    counters: BTreeMap<&'static str, Counter>,
    children: Vec<u64>,
}
impl Recorder {
    fn begin(&mut self) {
        self.children.push(0);
    }
    fn finish(&mut self, name: &'static str, cpu: u64, wall: u64, failed: bool) {
        let children = self
            .children
            .pop()
            .expect("callback scopes finish in order");
        if let Some(parent) = self.children.last_mut() {
            *parent += cpu;
        }
        let counter = self.counters.entry(name).or_default();
        counter.calls += 1;
        counter.inclusive_cpu_ns += cpu;
        counter.exclusive_cpu_ns += cpu.saturating_sub(children);
        counter.wall_ns += wall;
        counter.clock_failures += u64::from(failed);
    }
}
thread_local! { static RECORDER: RefCell<Recorder> = RefCell::default(); }
fn level() -> u8 {
    PROBE.get().map_or(0, |probe| probe.level)
}

fn thread_cpu_ns() -> Option<u64> {
    PROBE.get().and_then(|probe| (probe.thread_cpu_ns)())
}

fn wall_now() -> Tick {
    PROBE.get().map_or(Tick(0), |probe| (probe.wall)())
}
pub struct Scope {
    name: &'static str,
    cpu: Option<u64>,
    wall: Tick,
    _local: PhantomData<Rc<()>>,
}
pub fn scope(name: &'static str) -> Option<Scope> {
    (level() > 0).then(|| {
        RECORDER.with(|state| state.borrow_mut().begin());
        Scope {
            name,
            cpu: thread_cpu_ns(),
            wall: wall_now(),
            _local: PhantomData,
        }
    })
}
pub fn detail(name: &'static str) -> Option<Scope> {
    if level() > 1 {
        scope(name)
    } else {
        None
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        let cpu = self
            .cpu
            .zip(thread_cpu_ns())
            .map(|(a, b)| b.saturating_sub(a));
        RECORDER.with(|state| {
            state.borrow_mut().finish(
                self.name,
                cpu.unwrap_or(0),
                wall_now().saturating_duration_since(self.wall).as_nanos() as u64,
                cpu.is_none(),
            )
        });
    }
}
pub(crate) fn snapshot() -> BTreeMap<&'static str, Counter> {
    RECORDER.with(|state| state.borrow().counters.clone())
}
pub(crate) fn delta(
    before: &BTreeMap<&'static str, Counter>,
    after: &BTreeMap<&'static str, Counter>,
) -> BTreeMap<&'static str, Counter> {
    after
        .iter()
        .map(|(&name, &end)| {
            let start = before.get(name).copied().unwrap_or_default();
            (
                name,
                Counter {
                    calls: end.calls - start.calls,
                    inclusive_cpu_ns: end.inclusive_cpu_ns - start.inclusive_cpu_ns,
                    exclusive_cpu_ns: end.exclusive_cpu_ns - start.exclusive_cpu_ns,
                    wall_ns: end.wall_ns - start.wall_ns,
                    clock_failures: end.clock_failures - start.clock_failures,
                },
            )
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_idle_callbacks_account_exclusive_cpu_and_interval_deltas() {
        let mut r = Recorder::default();
        let before = r.counters.clone();
        r.begin();
        r.begin();
        r.finish("native", 5, 8, false);
        r.finish("poll", 20, 30, false);
        let change = delta(&before, &r.counters);
        assert_eq!(change["poll"].inclusive_cpu_ns, 20);
        assert_eq!(change["poll"].exclusive_cpu_ns, 15);
        assert_eq!(change["native"].exclusive_cpu_ns, 5);
        let before = r.counters.clone();
        r.begin();
        r.finish("poll", 2, 3, true);
        let change = delta(&before, &r.counters);
        assert_eq!(change["poll"].calls, 1);
        assert_eq!(change["poll"].exclusive_cpu_ns, 2);
        assert_eq!(change["poll"].clock_failures, 1);
    }
}
