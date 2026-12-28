use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use backend_client::{BackendConfig, BackendHandle, BackendPhase, Endpoint};
use local_api::{ApiState, BackendResponse};
use shell::backend_control::{BackendDrain, BackendLogs, BackendStatus, BackendStop};
use tokio::sync::{mpsc, oneshot, watch};
use ui_core::host::{HostError, HostFuture};

use crate::host::clock::DesktopClock;
use ::shell::metrics::LaunchMetrics;
use ::shell::services::rt;

use super::operator_api::{OperatorApi, OperatorWindows};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitScope {
    Ui,
    UiAndBackend,
    #[cfg(windows)]
    ForUpdate,
}

/// Process-wide attachment and state bridge.
///
/// Every GPUI window owns an independent `SharedApiState` because layout,
/// selections, drafts, and mounted streams are window-local. The backend
/// process is process-global, however, so the broker starts it once and
/// every window subscribes to it and attaches its own projections to the
/// running backend URL. Domain persistence and file watching are owned by
/// the backend sidecar and never opened by the GPUI process.
#[derive(Clone)]
pub struct BackendBroker {
    inner: Arc<BackendBrokerInner>,
}

type Reply<T> = oneshot::Sender<anyhow::Result<T>>;

pub(super) enum Command {
    Status(Reply<BackendStatus>),
    Logs(Reply<BackendLogs>),
    Drain(Reply<BackendDrain>),
    Stop {
        restart: bool,
        reply: Reply<BackendStop>,
    },
}

// Commands belong to one authenticated generation. Never replay a request
// queued on an old connection against a newly selected server.
#[derive(Default)]
enum Control {
    #[default]
    Disconnected,
    Attached(mpsc::UnboundedSender<Command>),
    Stopped(Box<BackendStatus>),
}

struct BackendBrokerInner {
    endpoint: watch::Sender<Endpoint>,
    control: std::sync::Mutex<Control>,
    /// The process clock; every window's drivers measure time against it,
    /// so ticks agree across the services threads and the UI thread.
    clock: DesktopClock,
    supervision_started: AtomicBool,
    restart_generation: AtomicU64,
    shutdown: tokio::sync::watch::Sender<Option<QuitScope>>,
    stopped: tokio::sync::watch::Sender<Option<Result<(), String>>>,
    running_turns: AtomicUsize,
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
                endpoint: watch::channel(Endpoint::Local).0,
                control: Default::default(),
                supervision_started: AtomicBool::new(false),
                restart_generation: AtomicU64::new(0),
                shutdown: tokio::sync::watch::channel(None).0,
                stopped: tokio::sync::watch::channel(None).0,
                running_turns: AtomicUsize::new(0),
                state,
            }),
        }
    }

    /// Start the process-wide backend on its own thread. Launch calls this
    /// before GPUI starts, so the server boots beside window creation rather
    /// than after it. Every window, the first included, attaches through
    /// [`follow_shared_backend`]. Later calls do nothing.
    pub fn start_supervision(&self, metrics: LaunchMetrics, endpoint: backend_client::Endpoint) {
        if self.inner.supervision_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.inner.endpoint.send_replace(endpoint);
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
                        broker
                            .inner
                            .supervision_started
                            .store(false, Ordering::Release);
                        broker
                            .inner
                            .stopped
                            .send_replace(Some(Err(error.to_string())));
                        return;
                    }
                };
                runtime.block_on(supervise_backend(broker, metrics));
            })
            .expect("spawn backend supervision thread");
    }

    /// Subscribe before triggering a replacement so even a fast local
    /// re-attach cannot be mistaken for the previous Ready state.
    pub(super) fn next_ready(&self) -> HostFuture<()> {
        let mut states = self.subscribe();
        Box::pin(async move {
            loop {
                states
                    .changed()
                    .await
                    .map_err(|_| HostError::Disconnected)?;
                match &states.borrow_and_update().phase {
                    BackendPhase::Ready { .. } => return Ok(()),
                    BackendPhase::Failed { error } => return Err(HostError::Io(error.clone())),
                    BackendPhase::Idle | BackendPhase::Starting => {}
                }
            }
        })
    }

    pub(super) fn switch(&self, endpoint: Endpoint, metrics: LaunchMetrics) {
        if self.inner.supervision_started.load(Ordering::Acquire) {
            self.inner.endpoint.send_replace(endpoint);
        } else {
            self.start_supervision(metrics, endpoint);
        }
    }

    pub(super) fn stopped_status(&self) -> Option<BackendStatus> {
        match &*self.inner.control.lock().unwrap() {
            Control::Stopped(status) => Some(*status.clone()),
            _ => None,
        }
    }

    pub(super) fn start_stopped(&self) {
        *self.inner.control.lock().unwrap() = Control::Disconnected;
        self.inner.endpoint.send_modify(|_| {});
    }

    pub(super) fn command<T: 'static>(
        &self,
        make: impl FnOnce(Reply<T>) -> Command,
    ) -> HostFuture<T> {
        let (tx, rx) = oneshot::channel();
        if let Control::Attached(commands) = &*self.inner.control.lock().unwrap() {
            let _ = commands.send(make(tx));
        }
        Box::pin(async move {
            rx.await
                .map_err(|_| HostError::Disconnected)?
                .map_err(|e| HostError::Io(e.to_string()))
        })
    }

    pub async fn shutdown(&self, scope: QuitScope) -> Result<(), String> {
        let mut stopped = self.inner.stopped.subscribe();
        self.inner.shutdown.send_replace(Some(scope));
        if !self.inner.supervision_started.load(Ordering::Acquire) {
            return Ok(());
        }
        loop {
            if let Some(result) = stopped.borrow_and_update().clone() {
                return result;
            }
            stopped.changed().await.map_err(|e| e.to_string())?;
        }
    }

    pub fn resume(&self) {
        self.inner.stopped.send_replace(None);
        self.inner.shutdown.send_replace(None);
    }

    fn shutting_down(&self) -> bool {
        self.inner.shutdown.borrow().is_some()
    }

    pub fn running_turns(&self) -> usize {
        self.inner.running_turns.load(Ordering::Acquire)
    }

    pub fn fail(&self, error: String) {
        let handle = BackendHandle::new();
        handle.set_phase(BackendPhase::Failed { error });
        publish_backend_state(self, &handle);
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

/// Serves the process's local operator API on its own thread for the life
/// of the process. Each request reaches a live workspace window through
/// `windows`; no window is bound to the server.
pub(crate) fn serve_operator_api(windows: OperatorWindows, broker: BackendBroker) {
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
                let local_api = ApiState::new(Arc::new(OperatorApi::new(windows)));
                if let Err(err) =
                    local_api::server::serve_in(local_api, settings::app_data_dir()).await
                {
                    tracing::warn!(target: "local-api", %err, "local api stopped");
                }
            });
        })
        .expect("spawn services thread");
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

/// Phones paired with the user's database keep dialing the same port across
/// launches. An isolated profile has its own database and pairings, and must
/// not take that port while the normal profile is closed.
fn profile(isolated_profile: bool) -> backend_client::process::BackendProfile {
    use backend_client::process::BackendProfile;
    if isolated_profile {
        BackendProfile::Isolated
    } else {
        BackendProfile::User
    }
}

fn local_config() -> BackendConfig {
    BackendConfig::new(settings::server_database_path())
        .with_config_path(settings::isolated_server_config_path())
        .with_dev_events_dir(Some(settings::app_data_dir().join("dev-events/backend")))
        .with_profile(profile(settings::isolated_app_data_dir().is_some()))
        .with_chats_dir(settings::user_chats_dir())
}

/// The login item only establishes residency. It never opens a window or
/// starts a second supervisor.
pub fn start_at_login() -> anyhow::Result<()> {
    let preferences = settings::BackendSettings::load()?;
    if !preferences.start_backend_at_login
        || preferences.endpoint != settings::BackendEndpointConfig::Local
        || settings::isolated_app_data_dir().is_some()
    {
        return Ok(());
    }
    settings::migrate_legacy_server_data()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(backend_client::start(local_config(), BackendHandle::new()))?;
    Ok(())
}

async fn supervise_backend(broker: BackendBroker, metrics: LaunchMetrics) {
    let mut endpoint = broker.inner.endpoint.subscribe();
    let config = local_config();
    let mut restart_generation = broker.restart_generation();
    let mut failure_count = 0usize;
    let mut shutdown = broker.inner.shutdown.subscribe();
    loop {
        if broker.shutting_down() {
            if broker.inner.stopped.borrow().is_none() {
                let result = if *shutdown.borrow() == Some(QuitScope::Ui)
                    || broker.stopped_status().is_some()
                {
                    Ok(())
                } else {
                    Err("Backend is unavailable".to_string())
                };
                broker.inner.stopped.send_replace(Some(result));
            }
            let _ = shutdown.wait_for(Option::is_none).await;
            continue;
        }
        if broker.stopped_status().is_some() && !endpoint.has_changed().unwrap_or(false) {
            tokio::select! {
                _ = endpoint.changed() => {},
                _ = shutdown.wait_for(Option::is_some) => continue,
            }
        }
        *broker.inner.control.lock().unwrap() = Control::Disconnected;
        let handle = BackendHandle::new();
        let current = endpoint.borrow_and_update().clone();
        handle.set_phase(BackendPhase::Starting);
        publish_backend_state(&broker, &handle);
        let startup_metrics = metrics.clone();
        let startup = backend_client::attach_or_spawn(
            config.clone().with_endpoint(current),
            handle.clone(),
            move |stage| {
                if !startup_metrics.is_enabled() {
                    return;
                }
                let name = match stage {
                    backend_client::BackendStartupStage::Resolving => "backend_resolve_started_ms",
                    backend_client::BackendStartupStage::Spawned => "embedded_server_spawned_ms",
                    backend_client::BackendStartupStage::HealthReady => {
                        "embedded_server_healthy_ms"
                    }
                    backend_client::BackendStartupStage::AuthenticatedReady => {
                        "embedded_server_authenticated_ms"
                    }
                };
                startup_metrics.mark(name);
            },
        );
        // Quitting the UI does not need to wait for a slow network or the
        // startup deadline. An explicit stop still needs the attachment.
        let result = tokio::select! {
            _=shutdown.wait_for(|scope|*scope==Some(QuitScope::Ui))=>continue,
            _=endpoint.changed()=>continue,
            result=startup=>result,
        };
        match result {
            Ok(mut process) => {
                metrics.mark("backend_ready_ms");
                failure_count = 0;
                let (tx, mut commands) = mpsc::unbounded_channel();
                if process.attachment().is_some() {
                    *broker.inner.control.lock().unwrap() = Control::Attached(tx);
                }
                publish_backend_state(&broker, &handle);
                let result = tokio::select! {
                    _ = endpoint.changed() => Ok(()),
                    result = monitor(&broker, &mut process, &mut restart_generation, &mut commands) => result,
                };
                if broker.stopped_status().is_some() {
                    handle.set_phase(BackendPhase::Idle);
                    publish_backend_state(&broker, &handle);
                } else {
                    *broker.inner.control.lock().unwrap() = Control::Disconnected;
                }
                broker.inner.running_turns.store(0, Ordering::Release);
                drop(process);
                if broker.shutting_down() {
                    handle.set_phase(BackendPhase::Idle);
                    publish_backend_state(&broker, &handle);
                    broker
                        .inner
                        .stopped
                        .send_replace(Some(result.map_err(|e| e.to_string())));
                    continue;
                }
                if let Err(error) = result {
                    handle.set_phase(BackendPhase::Failed {
                        error: error.to_string(),
                    });
                    publish_backend_state(&broker, &handle);
                } else {
                    // The drained generation exited. Reconnect immediately.
                    continue;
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
            if endpoint.has_changed().unwrap_or(false) {
                break;
            }
            let requested = broker.restart_generation();
            if requested != restart_generation {
                restart_generation = requested;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

async fn monitor(
    broker: &BackendBroker,
    process: &mut backend_client::ServerProcess,
    restart_generation: &mut u64,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> anyhow::Result<()> {
    let mut shutdown = broker.inner.shutdown.subscribe();
    let Some(server) = process.attachment() else {
        loop {
            let scope = *shutdown.borrow_and_update();
            #[cfg(windows)]
            if scope == Some(QuitScope::ForUpdate) {
                if let Err(error) = process.drain_isolated().await {
                    // A failed installer barrier must retain the isolated
                    // guard. Dropping it here would kill the active turns.
                    broker
                        .inner
                        .stopped
                        .send_replace(Some(Err(error.to_string())));
                    let _ = shutdown
                        .wait_for(|scope| *scope != Some(QuitScope::ForUpdate))
                        .await;
                    continue;
                }
                while process.is_running() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                return Ok(());
            }
            if scope.is_some() || *restart_generation != broker.restart_generation() {
                *restart_generation = broker.restart_generation();
                return process.shutdown().await;
            }
            anyhow::ensure!(process.is_running(), "isolated backend exited");
            tokio::select! {_=shutdown.changed()=>{},_=tokio::time::sleep(Duration::from_millis(250))=>{}}
        }
    };
    let mut health = server.initial_health().clone();
    let local = server.local_process_alive().is_some();
    let mut draining = health.draining;
    let mut drain_due = (local && needs_update(&health)).then(tokio::time::Instant::now);
    tracing::info!(target:"backend",pid=?health.pid,runtime_id=?health.runtime_id,version=?health.version,"backend attached");
    loop {
        broker.inner.running_turns.store(
            health.running_turns.unwrap_or_default() as usize,
            Ordering::Release,
        );
        let scope = *shutdown.borrow_and_update();
        match scope {
            Some(QuitScope::Ui) => return Ok(()),
            Some(QuitScope::UiAndBackend) => return server.stop().await,
            #[cfg(windows)]
            Some(QuitScope::ForUpdate) => {
                if !local {
                    return Ok(());
                }
                if !draining {
                    server.drain().await?;
                }
                while server.local_process_alive() == Some(true) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                return Ok(());
            }
            None => {}
        }
        let requested = broker.restart_generation();
        if requested != *restart_generation
            || drain_due.is_some_and(|due| due <= tokio::time::Instant::now())
        {
            *restart_generation = requested;
            drain_due = None;
            if !draining {
                match server.drain().await {
                    Ok(()) => draining = true,
                    Err(error) => {
                        tracing::warn!(%error,"cannot drain backend; keeping sessions connected");
                        if error
                            .downcast_ref::<reqwest::Error>()
                            .is_some_and(|e| e.status().is_none_or(|s| s.is_server_error()))
                        {
                            drain_due = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                        }
                    }
                }
            }
        }
        let interval = if draining { 250 } else { 1000 };
        let poll = tokio::time::sleep(Duration::from_millis(interval));
        tokio::pin!(poll);
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = &mut poll => break,
                Some(command) = commands.recv() => match command {
                    Command::Status(reply) => {
                        let _ = reply.send(status(server).await);
                    }
                    Command::Logs(reply) => {
                        let _ = reply.send(server.backend_logs().await);
                    }
                    Command::Drain(reply) => {
                        let result = server.backend_drain::<BackendDrain>().await;
                        draining |= result.as_ref().is_ok_and(|drain| drain.draining);
                        let _ = reply.send(result);
                    }
                    Command::Stop { restart, reply } => {
                        let result = stop(server, broker, restart).await;
                        let stopped = result.is_ok();
                        let _ = reply.send(result);
                        if stopped {
                            return Ok(());
                        }
                    }
                }
            }
        }
        if broker.shutting_down() {
            continue;
        }
        if draining && server.local_process_alive() == Some(false) {
            return Ok(());
        }
        let result = tokio::select! {
            _=shutdown.changed()=>continue,
            result=server.health()=>result
        };
        match result {
            Ok(next) => {
                draining |= next.draining;
                health = next;
            }
            Err(_) if draining && local => {
                // The listener closes before process exit. The old binary
                // can still own the database lock during this interval.
                if server.local_process_alive() == Some(false) {
                    return Ok(());
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn status(server: &backend_client::Attachment) -> anyhow::Result<BackendStatus> {
    let mut status: BackendStatus = server.backend_status().await?;
    // A remote server may advertise the loopback address on its own host.
    status.url = server.base_url().to_owned();
    Ok(status)
}

async fn stop(
    server: &backend_client::Attachment,
    broker: &BackendBroker,
    restart: bool,
) -> anyhow::Result<BackendStop> {
    let mut snapshot = status(server).await?;
    let result = server.backend_stop().await?;
    // The response precedes release of the database lock.
    while server.local_process_alive() == Some(true) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !restart {
        snapshot.status = "stopped".into();
        snapshot.draining = false;
        snapshot.running_turns = 0;
        snapshot.connected_clients = 0;
        snapshot.pid = 0;
        *broker.inner.control.lock().unwrap() = Control::Stopped(Box::new(snapshot));
    }
    Ok(result)
}

fn needs_update(health: &backend_client::BackendHealth) -> bool {
    health
        .version
        .as_deref()
        .is_some_and(|v| !v.is_empty() && v != env!("CARGO_PKG_VERSION"))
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
    fn only_the_normal_profile_is_resident() {
        use backend_client::process::BackendProfile;
        assert_eq!(profile(false), BackendProfile::User);
        assert_eq!(profile(true), BackendProfile::Isolated);
    }

    #[test]
    fn only_known_different_versions_require_drain() {
        let mut health = backend_client::BackendHealth::default();
        assert!(!needs_update(&health));
        health.version = Some(env!("CARGO_PKG_VERSION").into());
        assert!(!needs_update(&health));
        health.version = Some("old".into());
        health.running_turns = Some(2);
        assert!(needs_update(&health));
    }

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
    fn backend_broker_clones_share_the_restart_generation() {
        let broker = BackendBroker::new(DesktopClock::new(std::time::Instant::now()));
        let peer = broker.clone();
        assert_eq!(broker.restart_generation(), 0);
        peer.request_restart();
        assert_eq!(broker.restart_generation(), 1);
    }

    #[test]
    fn commands_do_not_follow_a_replaced_attachment() {
        let broker = BackendBroker::new(DesktopClock::new(std::time::Instant::now()));
        let (sender, receiver) = mpsc::unbounded_channel();
        *broker.inner.control.lock().unwrap() = Control::Attached(sender);
        let pending = broker.command(Command::Drain);
        drop(receiver);
        let (sender, mut replacement) = mpsc::unbounded_channel();
        *broker.inner.control.lock().unwrap() = Control::Attached(sender);
        assert_eq!(
            futures::executor::block_on(pending),
            Err(HostError::Disconnected)
        );
        assert!(replacement.try_recv().is_err());
    }

    #[test]
    fn explicit_start_wakes_a_stopped_supervisor_and_waits_for_new_readiness() {
        let broker = BackendBroker::new(DesktopClock::new(std::time::Instant::now()));
        let mut endpoint = broker.inner.endpoint.subscribe();
        *broker.inner.control.lock().unwrap() = Control::Stopped(Box::default());
        let mut ready = broker.next_ready();
        broker.start_stopped();
        assert!(endpoint.has_changed().unwrap());
        assert!(broker.stopped_status().is_none());
        endpoint.borrow_and_update();
        assert!(futures::FutureExt::now_or_never(&mut ready).is_none());
        broker.publish(
            BackendResponse::default(),
            BackendPhase::Ready {
                base_url: "http://localhost:4310".into(),
            },
        );
        assert_eq!(futures::executor::block_on(ready), Ok(()));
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
