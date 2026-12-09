use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use backend_client::{BackendConfig, BackendHandle, BackendPhase};
use file_index::FileIndexer;
use local_api::{ApiState, BackendResponse};

use crate::host::clock::DesktopClock;
use ::shell::metrics::LaunchMetrics;
use ::shell::services::rt;
use ::shell::services::SharedApiState;

use super::operator_api::OperatorApi;
/// Owns the background services so they outlive startup. Held by the shell.
/// The field is not read: it exists for ownership (RAII). Dropping `indexer`
/// would release the file watchers, so the shell keeps it alive for the
/// process lifetime. Domain persistence is exclusively owned by the original
/// backend sidecar and is never opened by the GPUI process.
pub struct RuntimeServices {
    pub indexer: FileIndexer,
    /// The first window's bridge also serves the hook listener and the local
    /// operator API, for the life of the process.
    pub serves_host_api: bool,
}

/// Process-wide ownership and state bridge for the original sidecar runtime.
///
/// Every GPUI window owns an independent [`SharedApiState`] because layout,
/// selections, drafts, and mounted streams are window-local. The backend
/// process, hook listener, and local operator API are process-global in the
/// pinned desktop shell, however, so exactly one window may start them. Later
/// windows subscribe to this broker and attach their own projections to the
/// already-running backend URL.
#[derive(Clone)]
pub struct BackendBroker {
    inner: Arc<BackendBrokerInner>,
}

struct BackendBrokerInner {
    /// The process clock; every window's drivers measure time against it,
    /// so ticks agree across the services threads and the UI thread.
    clock: DesktopClock,
    primary_claimed: AtomicBool,
    supervision_started: AtomicBool,
    restart_generation: AtomicU64,
    shutdown_requested: AtomicBool,
    stopped: tokio::sync::watch::Sender<bool>,
    state: tokio::sync::watch::Sender<BrokerBackendState>,
}

#[derive(Clone, Debug)]
pub(crate) struct BrokerBackendState {
    response: BackendResponse,
    pub(crate) phase: BackendPhase,
}

impl BackendBroker {
    pub fn new(clock: DesktopClock) -> Self {
        let (state, _receiver) = tokio::sync::watch::channel(BrokerBackendState {
            response: BackendResponse::default(),
            phase: BackendPhase::Idle,
        });
        Self {
            inner: Arc::new(BackendBrokerInner {
                clock,
                primary_claimed: AtomicBool::new(false),
                supervision_started: AtomicBool::new(false),
                restart_generation: AtomicU64::new(0),
                shutdown_requested: AtomicBool::new(false),
                stopped: tokio::sync::watch::channel(false).0,
                state,
            }),
        }
    }

    /// Start the process-wide backend on its own thread. Launch calls this
    /// before GPUI starts, so the server boots beside window creation rather
    /// than after it. Every window, the first included, attaches through
    /// [`follow_shared_backend`]. Later calls do nothing.
    pub fn start_supervision(&self, metrics: LaunchMetrics) {
        if self.inner.supervision_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let broker = self.clone();
        std::thread::Builder::new()
            .name("chro-backend".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("chro-backend-io")
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        tracing::error!(%error, "failed to build backend runtime");
                        return;
                    }
                };
                runtime.block_on(supervise_backend(broker, metrics));
            })
            .expect("spawn backend supervision thread");
    }

    fn claim_primary(&self) -> bool {
        self.inner
            .primary_claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub async fn shutdown(&self) {
        let mut stopped = self.inner.stopped.subscribe();
        self.inner.shutdown_requested.store(true, Ordering::Release);
        if !self.inner.primary_claimed.load(Ordering::Acquire) {
            return;
        }
        while !*stopped.borrow_and_update() {
            if stopped.changed().await.is_err() {
                break;
            }
        }
    }

    pub fn resume(&self) {
        self.inner.stopped.send_replace(false);
        self.inner
            .shutdown_requested
            .store(false, Ordering::Release);
    }

    fn shutting_down(&self) -> bool {
        self.inner.shutdown_requested.load(Ordering::Acquire)
    }

    pub fn request_restart(&self) {
        self.inner.restart_generation.fetch_add(1, Ordering::AcqRel);
    }

    fn restart_generation(&self) -> u64 {
        self.inner.restart_generation.load(Ordering::Acquire)
    }

    pub(crate) fn publish(&self, response: BackendResponse, phase: BackendPhase) {
        self.inner
            .state
            .send_replace(BrokerBackendState { response, phase });
    }

    /// The latest backend status, as the local API reports it.
    pub fn backend_response(&self) -> BackendResponse {
        self.inner.state.borrow().response.clone()
    }

    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<BrokerBackendState> {
        self.inner.state.subscribe()
    }
}

impl RuntimeServices {
    /// Start a window's background services after it is visible: the
    /// file-index watchers (already attached by the caller) and, for the
    /// first window, the hook listener and local operator API over its
    /// bridge, on their own thread. The window's shell runs its drivers.
    pub fn spawn_after_window_visible(
        metrics: LaunchMetrics,
        indexer: FileIndexer,
        api: SharedApiState,
        broker: BackendBroker,
    ) -> RuntimeServices {
        broker.start_supervision(metrics.clone());
        let primary = broker.claim_primary();
        if primary {
            std::thread::Builder::new()
                .name("chro-services".into())
                .spawn(move || {
                    let runtime = match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(runtime) => runtime,
                        Err(err) => {
                            tracing::error!(%err, "failed to build services runtime");
                            return;
                        }
                    };
                    let clock = broker.inner.clock.clone();
                    tokio::task::LocalSet::new().block_on(&runtime, async move {
                        let _drivers = install_driver_runtime(clock);
                        super::hooks::spawn_hook_listener(api.clone());
                        let local_api = ApiState::new(Arc::new(OperatorApi::new(api, broker)));
                        tokio::spawn(async move {
                            if let Err(err) =
                                local_api::server::serve_in(local_api, settings::app_data_dir())
                                    .await
                            {
                                tracing::warn!(target: "local-api", %err, "local api stopped");
                            }
                        });
                        // The hook listener runs on this task set for the
                        // life of the process.
                        futures::future::pending::<()>().await;
                    });
                })
                .expect("spawn services thread");
        }
        metrics.mark("services_started_ms");
        RuntimeServices {
            indexer,
            serves_host_api: primary,
        }
    }
}

/// Runs driver tasks on the services thread's local task set.
struct LocalTaskSet;

impl rt::Spawner for LocalTaskSet {
    fn spawn_local(&self, future: futures::future::LocalBoxFuture<'static, ()>) {
        tokio::task::spawn_local(future);
    }
}

/// Installs the drivers' runtime on the current services thread. Call it
/// inside the thread's local task set.
fn install_driver_runtime(clock: DesktopClock) -> rt::InstallGuard {
    rt::install(rt::DriverRuntime::new(
        std::rc::Rc::new(LocalTaskSet),
        std::rc::Rc::new(clock),
    ))
}

/// Launch the backend server as a managed child and mirror its status into
/// the local API surface. The spawned process is owned by this task; the
/// child also self-terminates via `CHRO_PARENT_PID` if the GUI dies.
///
/// After readiness the child is actively watched: a crashed backend must flip
/// the published phase to Failed instead of leaving a stale "ready".
fn local_backend_response(snapshot: backend_client::BackendStatusSnapshot) -> BackendResponse {
    let (phase, base_url, error) = match snapshot.phase {
        BackendPhase::Idle => (local_api::BackendPhaseResponse::Idle, None, None),
        BackendPhase::Starting => (local_api::BackendPhaseResponse::Starting, None, None),
        BackendPhase::Ready { base_url } => {
            (local_api::BackendPhaseResponse::Ready, Some(base_url), None)
        }
        BackendPhase::Failed { error } => {
            (local_api::BackendPhaseResponse::Failed, None, Some(error))
        }
    };
    BackendResponse {
        phase,
        base_url,
        error,
        // Filled from the published project list when the local API reads it.
        projects: Vec::new(),
        identity: snapshot
            .identity
            .map(|identity| local_api::BackendIdentityResponse {
                manifest_path: identity.manifest_path,
                source_commit: identity.source_commit,
                server_version: identity.server_version,
                contract_revision: identity.contract_revision,
                contract_fingerprint_sha256: identity.contract_fingerprint_sha256,
                binary_sha256: identity.binary_sha256,
            }),
        contract: local_api::BackendContractResponse::default(),
    }
}

fn publish_backend_state(broker: &BackendBroker, handle: &BackendHandle) {
    broker.publish(local_backend_response(handle.snapshot()), handle.phase());
}

async fn supervise_backend(broker: BackendBroker, metrics: LaunchMetrics) {
    let handle = BackendHandle::new();
    let config = BackendConfig::new(settings::server_database_path())
        .with_config_path(settings::isolated_server_config_path())
        .with_dev_events_dir(Some(settings::app_data_dir().join("dev-events/backend")));
    let mut restart_generation = broker.restart_generation();
    let mut failure_count = 0usize;
    publish_backend_state(&broker, &handle);
    loop {
        if broker.shutting_down() {
            broker.inner.stopped.send_replace(true);
            while broker.shutting_down() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        handle.set_phase(BackendPhase::Starting);
        publish_backend_state(&broker, &handle);
        let startup_metrics = metrics.clone();
        match backend_client::start_with_progress(config.clone(), handle.clone(), move |stage| {
            if !startup_metrics.is_enabled() {
                return;
            }
            let name = match stage {
                backend_client::BackendStartupStage::Resolving => "backend_resolve_started_ms",
                backend_client::BackendStartupStage::Spawned => "embedded_server_spawned_ms",
                backend_client::BackendStartupStage::HealthReady => "embedded_server_healthy_ms",
                backend_client::BackendStartupStage::AuthenticatedReady => {
                    "embedded_server_authenticated_ms"
                }
            };
            startup_metrics.mark(name);
        })
        .await
        {
            Ok(mut process) => {
                metrics.mark("backend_ready_ms");
                failure_count = 0;
                publish_backend_state(&broker, &handle);
                // Windows attach their own projections through the broker;
                // this task only owns the process.
                loop {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if broker.shutting_down() {
                        handle.set_phase(BackendPhase::Idle);
                        break;
                    }
                    let requested = broker.restart_generation();
                    if requested != restart_generation {
                        restart_generation = requested;
                        tracing::info!(target: "backend", "manual backend restart requested");
                        handle.set_phase(BackendPhase::Starting);
                        break;
                    }
                    if !process.is_running() {
                        tracing::warn!(target: "backend", "backend process exited");
                        handle.set_phase(BackendPhase::Failed {
                            error: "backend process exited; restarting".into(),
                        });
                        break;
                    }
                }
                // Detach every window's followers before the process stops.
                publish_backend_state(&broker, &handle);
                if let Err(error) = process.shutdown().await {
                    tracing::warn!(target: "backend", %error, "graceful backend shutdown failed");
                }
            }
            Err(_) => {
                // `start` records the exact error on the shared handle.
                publish_backend_state(&broker, &handle);
            }
        }

        failure_count = failure_count.saturating_add(1);
        let deadline = tokio::time::Instant::now() + backend_restart_delay(failure_count);
        while !broker.shutting_down() && tokio::time::Instant::now() < deadline {
            let requested = broker.restart_generation();
            if requested != restart_generation {
                restart_generation = requested;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn backend_restart_delay(failure_count: usize) -> Duration {
    const BACKOFF_MS: [u64; 5] = [250, 500, 1_000, 2_000, 4_000];
    Duration::from_millis(BACKOFF_MS[failure_count.saturating_sub(1).min(BACKOFF_MS.len() - 1)])
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn backend_restart_backoff_is_bounded() {
        assert_eq!(backend_restart_delay(1), Duration::from_millis(250));
        assert_eq!(backend_restart_delay(2), Duration::from_millis(500));
        assert_eq!(backend_restart_delay(3), Duration::from_secs(1));
        assert_eq!(backend_restart_delay(4), Duration::from_secs(2));
        assert_eq!(backend_restart_delay(5), Duration::from_secs(4));
        assert_eq!(backend_restart_delay(99), Duration::from_secs(4));
    }

    #[test]
    fn backend_broker_has_one_process_owner_and_shared_restart_generation() {
        let broker = BackendBroker::new(DesktopClock::new(std::time::Instant::now()));
        let peer = broker.clone();
        assert!(broker.claim_primary());
        assert!(!peer.claim_primary());
        assert_eq!(broker.restart_generation(), 0);
        peer.request_restart();
        assert_eq!(broker.restart_generation(), 1);
    }

    #[test]
    fn backend_broker_replays_the_latest_runtime_state_to_late_windows() {
        let broker = BackendBroker::new(DesktopClock::new(std::time::Instant::now()));
        let response = BackendResponse {
            phase: local_api::BackendPhaseResponse::Ready,
            base_url: Some("http://127.0.0.1:4310".into()),
            ..BackendResponse::default()
        };
        let phase = BackendPhase::Ready {
            base_url: "http://127.0.0.1:4310".into(),
        };
        broker.publish(response.clone(), phase.clone());

        let receiver = broker.subscribe();
        let snapshot = receiver.borrow().clone();
        assert_eq!(snapshot.response, response);
        assert_eq!(snapshot.phase, phase);
    }
}
