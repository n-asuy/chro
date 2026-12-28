//! Lifetime of one server, shared by HTTP requests and the shutdown future.
use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

use local_runtime::RuntimeError;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::AppState;

#[derive(Default)]
pub(crate) struct Backend {
    clients: Arc<AtomicU32>,
    draining: CancellationToken,
    admission: Mutex<Admission>,
}

// Serialize the final idle check with instance management. A drain must
// never reopen admission that the instance operator closed.
#[derive(Default)]
struct Admission {
    instance_paused: bool,
    stopping: bool,
}

pub(crate) struct ClientGuard(Arc<AtomicU32>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Backend {
    pub(crate) fn connected(&self) -> ClientGuard {
        self.clients.fetch_add(1, Ordering::Relaxed);
        ClientGuard(self.clients.clone())
    }

    pub(crate) fn draining(&self) -> bool {
        self.draining.is_cancelled()
    }
}

impl AppState {
    pub(crate) fn connected_clients(&self) -> u32 {
        let phones = self
            .mobile()
            .map_or(0, |hub| hub.table().connected_clients());
        self.backend
            .clients
            .load(Ordering::Relaxed)
            .saturating_add(phones)
    }

    pub(crate) async fn running_turns(&self) -> Result<u32, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*) FROM task_runs WHERE status IN ('pending', 'running')")
            .fetch_one(self.pool())
            .await
    }

    pub(crate) async fn pause_instance(
        &self,
    ) -> Result<server_contract::QuiesceAcknowledgement, RuntimeError> {
        let mut gate = self.backend.admission.lock().await;
        gate.instance_paused = true;
        self.runtime().quiesce().await
    }

    pub(crate) async fn resume_instance(&self) -> server_contract::ResumeAcknowledgement {
        let mut gate = self.backend.admission.lock().await;
        gate.instance_paused = false;
        if gate.stopping {
            return server_contract::ResumeAcknowledgement {
                accepting_turns: false,
                generation: self
                    .runtime()
                    .quiesce()
                    .await
                    .map_or(0, |ack| ack.generation),
            };
        }
        self.runtime().resume().await
    }

    pub(crate) async fn drain_backend(&self) -> Result<u32, RuntimeError> {
        let count = self.running_turns().await?;
        if count == 0 {
            self.settled().await?;
        }
        self.backend.draining.cancel();
        Ok(count)
    }

    pub(crate) async fn stop_backend(&self) -> Result<u32, RuntimeError> {
        let mut gate = self.backend.admission.lock().await;
        let result = self.interrupt_turns().await;
        if result.is_ok() {
            gate.stopping = true;
            self.backend.draining.cancel();
        } else if !gate.instance_paused && !gate.stopping {
            self.runtime().resume().await;
        }
        result
    }

    async fn interrupt_turns(&self) -> Result<u32, RuntimeError> {
        self.runtime().quiesce().await?;
        let runs: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM task_runs WHERE status IN ('pending', 'running')")
                .fetch_all(self.pool())
                .await?;
        for id in &runs {
            // Signal all drivers before waiting. The supervisor's final
            // quiesce below covers both termination and post-run writes.
            let _ended = self.runtime().stop_run(*id).await?;
        }
        Ok(runs.len() as u32)
    }

    /// A row can reach a terminal status before its driver finishes saving
    /// the session. Only the supervisor can certify idle atomically with
    /// registration. If a new run won that race, keep accepting turns.
    async fn settled(&self) -> Result<bool, RuntimeError> {
        let mut gate = self.backend.admission.lock().await;
        let snapshot = self.runtime().quiesce().await;
        if matches!(&snapshot, Ok(ack) if ack.running_runs == 0) {
            gate.stopping = true;
            return Ok(true);
        }
        if !gate.stopping && !gate.instance_paused {
            self.runtime().resume().await;
        }
        snapshot.map(|_| false)
    }

    pub(crate) async fn wait_for_drain(&self) {
        self.backend.draining.cancelled().await;
        let mut changes = self.runtime().events().subscribe_runs();
        loop {
            // Settlement after the terminal event has no separate event.
            let mut retry = Duration::from_secs(1);
            match self.running_turns().await {
                Ok(0) => match self.settled().await {
                    Ok(true) => return,
                    Ok(false) => retry = Duration::from_millis(100),
                    Err(err) => tracing::warn!(%err, "could not verify idle backend"),
                },
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "could not count running turns"),
            }
            tokio::select! {
                _ = changes.recv() => {}
                _ = tokio::time::sleep(retry) => {}
            }
        }
    }
}
