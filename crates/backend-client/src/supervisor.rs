//! Resolve a compatible resident or remote server, or start a local one.
//!
//! `start` drives the whole sequence and reports every transition through the
//! shared [`BackendHandle`], so callers only decide where the returned
//! [`ServerProcess`] lives. Only isolated children share that lifetime.
//! Readiness does not fetch application data: the caller's own first reads
//! are the first requests, so startup never asks for the projects twice.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;

use crate::client::BackendClient;
use crate::identity::{verify_server_binary, IdentityPolicy};
use crate::process::{
    pick_free_port, resolve_binary, BackendProfile, LaunchSpec, ServerProcess, SERVER_DB_ENV,
};
use crate::resident::{discover, Attachment, Endpoint};
use crate::status::{BackendHandle, BackendPhase};

const MAX_START_ATTEMPTS: usize = 3;

/// Observation points in the existing supervisor sequence. The observer does
/// not replace health checks, project fetching, or process ownership.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendStartupStage {
    Resolving,
    Spawned,
    HealthReady,
    AuthenticatedReady,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StartupWaitFailure {
    Exited,
    TimedOut,
}

fn should_retry_startup(failure: StartupWaitFailure, attempt: usize) -> bool {
    failure == StartupWaitFailure::Exited && attempt < MAX_START_ATTEMPTS
}

/// How the supervisor finds and runs the server.
#[derive(Debug, Clone)]
pub struct BackendConfig {
    /// Explicit binary path; `None` falls back to env override then `$PATH`.
    pub binary: Option<PathBuf>,
    /// Database file for the child. Overridden by `CHRO_GPUI_SERVER_DB`.
    pub db_path: PathBuf,
    /// Optional server-owned configuration document. Isolated GPUI profiles
    /// set this so language, editor, appearance, and notification preferences
    /// cannot leak into the user's production Chro profile.
    pub config_path: Option<PathBuf>,
    /// Optional local-only event directory passed to the child process.
    pub dev_events_dir: Option<PathBuf>,
    /// How long to wait for `/health` before declaring failure.
    pub health_deadline: Duration,
    /// Production launches require the current wire revision and capabilities.
    /// An adjacent package manifest, when supplied, also verifies the binary hash.
    pub identity_policy: IdentityPolicy,
    /// Isolated unless the caller launches the user's own database; see
    /// [`BackendProfile`].
    pub profile: BackendProfile,
    pub endpoint: Endpoint,
    /// The user's chats folder, for the user's own database only. Left out
    /// when `CHRO_GPUI_SERVER_DB` swaps the database, so a substituted
    /// database keeps its chats beside itself.
    pub chats_dir: Option<PathBuf>,
}

impl BackendConfig {
    pub fn new(db_path: PathBuf) -> BackendConfig {
        BackendConfig {
            binary: None,
            db_path,
            config_path: None,
            dev_events_dir: None,
            health_deadline: Duration::from_secs(15),
            identity_policy: IdentityPolicy::CompatibleContract,
            profile: BackendProfile::Isolated,
            endpoint: Endpoint::Local,
            chats_dir: None,
        }
    }

    pub fn with_chats_dir(mut self, chats_dir: Option<PathBuf>) -> Self {
        self.chats_dir = chats_dir;
        self
    }

    pub fn with_endpoint(mut self, endpoint: Endpoint) -> Self {
        self.endpoint = endpoint;
        self
    }

    pub fn with_profile(mut self, profile: BackendProfile) -> Self {
        self.profile = profile;
        self
    }

    pub fn with_config_path(mut self, config_path: Option<PathBuf>) -> Self {
        self.config_path = config_path;
        self
    }

    pub fn with_dev_events_dir(mut self, dev_events_dir: Option<PathBuf>) -> Self {
        self.dev_events_dir = dev_events_dir;
        self
    }

    fn launch_chats_dir(&self, effective_db_path: &std::path::Path) -> Option<PathBuf> {
        self.chats_dir
            .clone()
            .filter(|_| effective_db_path == self.db_path)
    }

    fn effective_db_path(&self) -> PathBuf {
        std::env::var(SERVER_DB_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|_| self.db_path.clone())
    }
}

/// Keep the returned handle for the life of the connection. A failure is
/// also published on the shared status handle.
pub async fn start(config: BackendConfig, handle: BackendHandle) -> Result<ServerProcess> {
    start_with_progress(config, handle, |_| {}).await
}

pub async fn start_with_progress(
    config: BackendConfig,
    handle: BackendHandle,
    progress: impl Fn(BackendStartupStage) + Send + Sync,
) -> Result<ServerProcess> {
    attach_or_spawn(config, handle, progress).await
}

pub async fn attach_or_spawn(
    config: BackendConfig,
    handle: BackendHandle,
    progress: impl Fn(BackendStartupStage) + Send + Sync,
) -> Result<ServerProcess> {
    start_observed(config, handle, progress, |_| {}).await
}

/// Observe authenticated health probes while startup is pending. This lets
/// callers coordinate readiness with external resources without polling time.
pub async fn start_with_probe_observer(
    config: BackendConfig,
    handle: BackendHandle,
    probe: impl Fn(bool) + Send + Sync,
) -> Result<ServerProcess> {
    start_observed(config, handle, |_| {}, probe).await
}

async fn start_observed(
    config: BackendConfig,
    handle: BackendHandle,
    progress: impl Fn(BackendStartupStage) + Send + Sync,
    probe: impl Fn(bool) + Send + Sync,
) -> Result<ServerProcess> {
    match start_inner(&config, &handle, &progress, &probe).await {
        Ok(process) => Ok(process),
        Err(err) => {
            let error = format!("{err:#}");
            tracing::warn!(target: "backend", %error, "backend startup failed");
            handle.set_phase(BackendPhase::Failed { error });
            Err(err)
        }
    }
}

async fn start_inner(
    config: &BackendConfig,
    handle: &BackendHandle,
    progress: &(impl Fn(BackendStartupStage) + Send + Sync),
    probe: &(impl Fn(bool) + Send + Sync),
) -> Result<ServerProcess> {
    progress(BackendStartupStage::Resolving);
    handle.set_phase(BackendPhase::Starting);
    let db_path = config.effective_db_path();
    let ready = |attachment: Attachment| {
        progress(BackendStartupStage::HealthReady);
        probe(true);
        handle.set_phase(BackendPhase::Ready {
            base_url: attachment.base_url().to_owned(),
        });
        progress(BackendStartupStage::AuthenticatedReady);
        Ok(ServerProcess::Attached(Box::new(attachment)))
    };
    if let Endpoint::Remote { url, token } = &config.endpoint {
        return ready(Attachment::remote(url, token).await?);
    }
    if config.profile == BackendProfile::User {
        if let Some(existing) = discover(&db_path)? {
            return ready(existing.verify().await?);
        }
    }
    let embedded =
        config.binary.is_none() && std::env::var_os(crate::process::SERVER_BIN_ENV).is_none();
    let binary = resolve_binary(config.binary.as_deref())?;
    if embedded {
        tracing::info!(
            target: "backend",
            source_commit = server_contract::SOURCE_COMMIT,
            contract_revision = server_contract::CONTRACT_REV,
            "using backend compiled into the app"
        );
    } else {
        let identity = verify_server_binary(&binary, config.identity_policy)?;
        if let Some(identity) = identity {
            tracing::info!(
                target: "backend",
                source_commit = %identity.source_commit,
                server_version = %identity.server_version,
                contract_revision = %identity.contract_revision,
                binary_sha256 = %identity.binary_sha256,
                "external backend identity verified"
            );
            handle.set_verified_identity(identity);
        }
    }
    let discovery_path = db_path.with_file_name(crate::process::DISCOVERY_FILE_NAME);
    let (process, unauthenticated) = {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let spec = LaunchSpec {
                binary: binary.clone(),
                embedded,
                port: pick_free_port()?,
                discovery_path: discovery_path.clone(),
                db_path: db_path.clone(),
                config_path: config.config_path.clone(),
                dev_events_dir: config.dev_events_dir.clone(),
                auth_token: std::sync::Arc::from(uuid::Uuid::new_v4().simple().to_string()),
                profile: config.profile,
                chats_dir: config.launch_chats_dir(&db_path),
            };
            let mut candidate = ServerProcess::launch(spec)?;
            progress(BackendStartupStage::Spawned);
            if config.profile == BackendProfile::User {
                // The child may have lost the database lock. In either case
                // the owner publishes its own PID, port and bearer. Never
                // retry spawning on a different port in this branch.
                let winner = tokio::time::timeout(config.health_deadline, async {
                    loop {
                        if let Some(owner) = discover(&db_path)? {
                            match owner.verify().await {
                                Ok(attachment) => return ready(attachment),
                                Err(err)
                                    if err
                                        .downcast_ref::<reqwest::Error>()
                                        .is_some_and(|e| e.is_connect()) => {}
                                Err(err) => return Err(err),
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                })
                .await
                .map_err(|_| {
                    anyhow::anyhow!("timed out waiting for authenticated resident backend")
                })?;
                return winner;
            }
            let candidate_client = crate::native_client(candidate.base_url());
            // Built while the child boots, so the hardening check after
            // health costs one request rather than a new HTTP client.
            let unauthenticated = crate::client::without_auth(candidate.base_url());

            match wait_until_healthy_or_exited(
                &candidate_client,
                &mut candidate,
                config.health_deadline,
                probe,
            )
            .await
            {
                Ok(()) => {
                    progress(BackendStartupStage::HealthReady);
                    break (candidate, unauthenticated);
                }
                Err(failure) if should_retry_startup(failure, attempt) => {
                    tracing::warn!(
                        target: "backend",
                        attempt,
                        max_attempts = MAX_START_ATTEMPTS,
                        base_url = %candidate_client.adapter().base_url(),
                        "backend exited during startup; retrying with a fresh port"
                    );
                    drop(candidate);
                }
                Err(StartupWaitFailure::Exited) => {
                    anyhow::bail!(
                        "backend exited during startup after {attempt} attempts (before becoming healthy)"
                    );
                }
                Err(StartupWaitFailure::TimedOut) => {
                    anyhow::bail!(
                        "backend at {} not healthy after {:?}",
                        candidate_client.adapter().base_url(),
                        config.health_deadline
                    );
                }
            }
        }
    };
    if matches!(unauthenticated.health().await, Ok(true)) {
        anyhow::bail!(
            "backend accepted an unauthenticated health request; rebuild the hardened sidecar"
        );
    }
    if config.identity_policy != IdentityPolicy::UnverifiedTestFixture {
        let health = crate::native_client(process.base_url())
            .health_contract()
            .await?;
        if !health.supports_current_contract() {
            anyhow::bail!(
                "backend does not support contract {} and capabilities {:?}",
                server_contract::CONTRACT_REV,
                server_contract::REQUIRED_CAPABILITIES
            );
        }
    }
    process.publish_discovery()?;
    handle.set_phase(BackendPhase::Ready {
        base_url: process.base_url(),
    });
    progress(BackendStartupStage::AuthenticatedReady);
    Ok(process)
}

/// Health-poll while also watching the child: a server that dies during boot
/// (bad db path, port lost to a race) fails immediately with its exit status
/// instead of burning the whole deadline on connection errors.
async fn wait_until_healthy_or_exited(
    client: &BackendClient,
    process: &mut ServerProcess,
    deadline: Duration,
    probe: &(impl Fn(bool) + Send + Sync),
) -> std::result::Result<(), StartupWaitFailure> {
    let started = std::time::Instant::now();
    loop {
        if !process.is_running() {
            return Err(StartupWaitFailure::Exited);
        }
        let healthy = matches!(client.health().await, Ok(true));
        probe(healthy);
        if healthy {
            return Ok(());
        }
        if started.elapsed() > deadline {
            return Err(StartupWaitFailure::TimedOut);
        }
        // A healthy sidecar should not spend most of a frame budget waiting
        // for the next probe. Readiness still requires authenticated health;
        // the process-exit check and startup deadline remain unchanged.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_retry_is_bounded_and_only_applies_to_early_exit() {
        assert!(should_retry_startup(StartupWaitFailure::Exited, 1));
        assert!(should_retry_startup(StartupWaitFailure::Exited, 2));
        assert!(!should_retry_startup(StartupWaitFailure::Exited, 3));
        assert!(!should_retry_startup(StartupWaitFailure::TimedOut, 1));
    }

    #[test]
    fn the_chats_folder_belongs_to_the_configured_database() {
        let chats = PathBuf::from("/Users/me/Documents/Chro");
        let config = BackendConfig::new(PathBuf::from("/data/db.sqlite"));
        assert_eq!(config.launch_chats_dir(&config.db_path.clone()), None);
        let config = config.with_chats_dir(Some(chats.clone()));
        assert_eq!(
            config.launch_chats_dir(std::path::Path::new("/data/db.sqlite")),
            Some(chats)
        );
        assert_eq!(
            config.launch_chats_dir(std::path::Path::new("/tmp/other.sqlite")),
            None
        );
    }

    #[test]
    fn profile_is_ephemeral_unless_the_caller_owns_the_database() {
        // Tests and probes must never take the ports phones paired with the
        // user's own database dial.
        let config = BackendConfig::new(PathBuf::from("/tmp/chro/db.sqlite"));
        assert_eq!(config.profile, BackendProfile::Isolated);
        let config = config.with_profile(BackendProfile::User);
        assert_eq!(config.profile, BackendProfile::User);
    }

    #[test]
    fn local_event_directory_is_carried_by_the_backend_config() {
        let config = BackendConfig::new(PathBuf::from("/tmp/chro/db.sqlite"))
            .with_dev_events_dir(Some(PathBuf::from("/tmp/chro/dev-events/backend")));
        assert_eq!(
            config.dev_events_dir.as_deref(),
            Some(std::path::Path::new("/tmp/chro/dev-events/backend"))
        );
    }
}
