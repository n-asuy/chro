//! Supervised terminal spawning with backpressure.
//!
//! Mirrors the reconstructed spawn state machine and its log stages. The
//! supervisor caps how many spawns run at once so a burst of new terminals
//! cannot stampede the process table.

use super::event_queue::EventQueue;
use super::pty::{Pty, PtyError};
use crate::TerminalSpec;
use std::sync::{Arc, Condvar, Mutex};

/// How many concurrent spawns are allowed before new ones must wait.
#[derive(Debug, Clone, Copy)]
pub struct SpawnPressure {
    pub max_in_flight: usize,
}

impl Default for SpawnPressure {
    fn default() -> Self {
        Self { max_in_flight: 4 }
    }
}

#[derive(Clone)]
pub struct TerminalSpawnSupervisor {
    pressure: SpawnPressure,
    shared: Arc<SharedPressure>,
}

#[derive(Default)]
struct SharedPressure {
    in_flight: Mutex<usize>,
    available: Condvar,
}

struct SpawnPermit<'a> {
    shared: &'a SharedPressure,
}

impl Drop for SpawnPermit<'_> {
    fn drop(&mut self) {
        let mut in_flight = self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *in_flight = in_flight.saturating_sub(1);
        self.shared.available.notify_one();
    }
}

impl TerminalSpawnSupervisor {
    pub fn new(pressure: SpawnPressure) -> Self {
        Self {
            pressure: SpawnPressure {
                max_in_flight: pressure.max_in_flight.max(1),
            },
            shared: Arc::default(),
        }
    }

    pub fn in_flight(&self) -> usize {
        *self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn acquire(&self, id: crate::TerminalId) -> SpawnPermit<'_> {
        self.acquire_observed(id, || {})
    }

    fn acquire_observed(
        &self,
        id: crate::TerminalId,
        mut on_backpressure: impl FnMut(),
    ) -> SpawnPermit<'_> {
        let mut in_flight = self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *in_flight >= self.pressure.max_in_flight {
            tracing::debug!(target: "terminal_spawn", ?id, "supervisor.backpressure");
            on_backpressure();
            in_flight = self
                .shared
                .available
                .wait(in_flight)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *in_flight += 1;
        tracing::debug!(target: "terminal_spawn", ?id, "supervisor.acquire");
        SpawnPermit {
            shared: &self.shared,
        }
    }

    /// Run the supervised spawn. Emits the same staged trace events the
    /// reconstruction observed, so spawn latency stays measurable.
    pub fn spawn(&self, spec: &TerminalSpec) -> Result<(Pty, EventQueue), PtyError> {
        let id = spec.id;
        tracing::debug!(target: "terminal_spawn", ?id, "view.spawn_start");
        let _permit = self.acquire(id);

        let result = (|| {
            tracing::debug!(target: "terminal_spawn", ?id, "builder.pty_create_start");
            let spawned = Pty::spawn(spec)?;
            tracing::debug!(target: "terminal_spawn", ?id, "builder.child_spawned");
            tracing::debug!(target: "terminal_spawn", ?id, "builder.ready");
            Ok(spawned)
        })();

        match &result {
            Ok(_) => tracing::debug!(target: "terminal_spawn", ?id, "view.spawn_ready"),
            Err(err) => {
                tracing::warn!(target: "terminal_spawn", ?id, %err, "supervisor.outcome_error")
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::thread;

    use super::*;

    #[test]
    fn shared_clones_apply_real_backpressure_and_release_permits() {
        let supervisor = TerminalSpawnSupervisor::new(SpawnPressure { max_in_flight: 2 });
        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(9));
        let pair = Arc::new(Barrier::new(2));
        let mut workers = Vec::new();
        let held = [
            supervisor.acquire(crate::TerminalId::new()),
            supervisor.acquire(crate::TerminalId::new()),
        ];
        let (blocked_tx, blocked_rx) = std::sync::mpsc::channel();

        for _ in 0..8 {
            let supervisor = supervisor.clone();
            let active = active.clone();
            let maximum = maximum.clone();
            let start = start.clone();
            let pair = pair.clone();
            let blocked_tx = blocked_tx.clone();
            workers.push(thread::spawn(move || {
                start.wait();
                let mut reported = false;
                let _permit = supervisor.acquire_observed(crate::TerminalId::new(), || {
                    if !reported {
                        blocked_tx.send(()).unwrap();
                        reported = true;
                    }
                });
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                maximum.fetch_max(now, Ordering::SeqCst);
                pair.wait();
                active.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        start.wait();
        for _ in 0..8 {
            blocked_rx
                .recv_timeout(std::time::Duration::from_secs(3))
                .expect("worker must report backpressure while both permits are held");
        }
        drop(held);
        for worker in workers {
            worker.join().expect("join spawn pressure worker");
        }

        assert_eq!(maximum.load(Ordering::SeqCst), 2);
        assert_eq!(supervisor.in_flight(), 0);
    }

    #[test]
    fn zero_capacity_is_normalized_to_one_permit() {
        let supervisor = TerminalSpawnSupervisor::new(SpawnPressure { max_in_flight: 0 });
        let permit = supervisor.acquire(crate::TerminalId::new());
        assert_eq!(supervisor.in_flight(), 1);
        drop(permit);
        assert_eq!(supervisor.in_flight(), 0);
    }
}
