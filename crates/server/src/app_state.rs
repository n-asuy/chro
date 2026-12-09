use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use local_runtime::LocalRuntime;
use runtime::Runtime;
use serde_json::json;
use sqlx::{Pool, Sqlite};
use tokio::sync::Semaphore;

use crate::agent_sign_in::AgentSignIns;
use crate::browser_session::BrowserService;
use crate::mobile::MobileHub;
use crate::operator::IdempotencyLedger;
use crate::perf;
use crate::routes::rpc::cli_status::LatestReleaseCache;
use crate::runtime_identity::RuntimeIdentity;

/// Once-per-process gate for index pre-warming, keyed by canonical repo path.
/// A single warm is enough: afterwards the lazy paths keep each index fresh
/// (the cbase index self-invalidates by mtime; the name-search index refreshes
/// its git-history ranking on HeadMoved via its git-state subscription, once
/// HEAD settles).
#[derive(Default)]
pub(crate) struct PrewarmRegistry {
    warmed: Mutex<HashSet<PathBuf>>,
}

impl PrewarmRegistry {
    /// True exactly once per canonical path for the process lifetime.
    pub(crate) fn first_visit(&self, path: &Path) -> bool {
        let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.warmed.lock().unwrap().insert(canonical)
    }
}

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) runtime: LocalRuntime,
    pub(crate) browser: Arc<BrowserService>,
    pub(crate) latest_release_cache: Arc<LatestReleaseCache>,
    pub(crate) model_catalog_refresh: Arc<tokio::sync::Mutex<()>>,
    /// Signing this machine's agent CLIs in from the desktop (cloud machines only).
    pub(crate) agent_sign_ins: Arc<AgentSignIns>,
    /// Shared incremental frontmatter index reused across `.cbase` queries so
    /// repeated queries (tab re-activation) skip re-reading unchanged files.
    pub(crate) cbase_index: cbase::CbaseIndexCache,
    /// Bounds filesystem walks and materialization work across all cbase tabs.
    pub(crate) cbase_query_semaphore: Arc<Semaphore>,
    pub(crate) prewarm: Arc<PrewarmRegistry>,
    /// Runtime id and owner token of this server process.
    pub(crate) identity: Arc<RuntimeIdentity>,
    /// Request ids of recent mutating operator calls.
    pub(crate) idempotency: Arc<IdempotencyLedger>,
    /// Paired phones: whether their listener is starting, running or absent.
    pub(crate) mobile: Arc<tokio::sync::watch::Sender<MobileStatus>>,
}

/// Held by the task that starts the phone listener; see
/// [`AppState::begin_mobile_startup`].
pub(crate) struct MobileStartup(Arc<tokio::sync::watch::Sender<MobileStatus>>);

impl Drop for MobileStartup {
    fn drop(&mut self) {
        self.0.send_if_modified(|status| match status {
            MobileStatus::Starting => {
                *status = MobileStatus::Unavailable;
                true
            }
            MobileStatus::Unavailable | MobileStatus::Running(_) => false,
        });
    }
}

/// Phone pairing as the API sees it. The server starts the listener after it
/// begins serving; pairing requests in that window wait for the outcome
/// instead of reporting pairing as unavailable.
#[derive(Clone)]
pub(crate) enum MobileStatus {
    Starting,
    Running(Arc<MobileHub>),
    Unavailable,
}

impl AppState {
    pub(crate) fn new(runtime: LocalRuntime, identity: RuntimeIdentity) -> Self {
        Self {
            runtime,
            browser: Arc::new(BrowserService::new()),
            latest_release_cache: Arc::new(LatestReleaseCache::new()),
            model_catalog_refresh: Arc::new(tokio::sync::Mutex::new(())),
            agent_sign_ins: Arc::new(AgentSignIns::from_env()),
            cbase_index: cbase::CbaseIndexCache::new(),
            cbase_query_semaphore: Arc::new(Semaphore::new(2)),
            prewarm: Arc::new(PrewarmRegistry::default()),
            identity: Arc::new(identity),
            idempotency: Arc::new(IdempotencyLedger::default()),
            mobile: Arc::new(tokio::sync::watch::Sender::new(MobileStatus::Unavailable)),
        }
    }

    /// The hub if it is running now, without waiting for a startup.
    #[cfg(test)]
    pub(crate) fn mobile(&self) -> Option<Arc<MobileHub>> {
        match &*self.mobile.borrow() {
            MobileStatus::Running(hub) => Some(Arc::clone(hub)),
            MobileStatus::Starting | MobileStatus::Unavailable => None,
        }
    }

    /// The running hub, waiting while its listener is still starting.
    pub(crate) async fn mobile_when_started(&self) -> Option<Arc<MobileHub>> {
        let mut status = self.mobile.subscribe();
        let settled = status
            .wait_for(|status| !matches!(status, MobileStatus::Starting))
            .await;
        match settled.as_deref() {
            Ok(MobileStatus::Running(hub)) => Some(Arc::clone(hub)),
            _ => None,
        }
    }

    /// Mark the listener as starting; pairing requests wait from here on.
    /// Dropping the returned guard settles a startup that never installed a
    /// hub (an error or a panic) as unavailable, so no request waits forever.
    pub(crate) fn begin_mobile_startup(&self) -> MobileStartup {
        self.mobile.send_if_modified(|status| match status {
            MobileStatus::Unavailable => {
                *status = MobileStatus::Starting;
                true
            }
            MobileStatus::Starting | MobileStatus::Running(_) => false,
        });
        MobileStartup(self.mobile.clone())
    }

    /// Make the phone hub reachable from every clone of this state. Only the
    /// first install takes effect.
    pub(crate) fn install_mobile(&self, hub: Arc<MobileHub>) {
        self.mobile.send_if_modified(|status| match status {
            MobileStatus::Running(_) => false,
            MobileStatus::Starting | MobileStatus::Unavailable => {
                *status = MobileStatus::Running(hub);
                true
            }
        });
    }

    pub(crate) fn identity(&self) -> &RuntimeIdentity {
        &self.identity
    }

    pub(crate) fn idempotency(&self) -> &IdempotencyLedger {
        &self.idempotency
    }

    /// Warm the lazy indexes for a project the user just opened, in the
    /// background: the cbase frontmatter index (any later `.cbase` query hits
    /// warm per-file entries) and, for git repos, the name-search FST plus its
    /// HeadMoved invalidation wiring. Best-effort and once per process per
    /// path; never blocks the calling request.
    pub(crate) fn spawn_index_prewarm(&self, repo_path: PathBuf) {
        if !repo_path.is_dir() || !self.prewarm.first_visit(&repo_path) {
            return;
        }

        let runtime = self.runtime.clone();
        let cbase_index = self.cbase_index.clone();
        let cbase_query_semaphore = self.cbase_query_semaphore.clone();
        tokio::spawn(async move {
            let is_git_repo = repo_path.join(".git").exists();
            if is_git_repo {
                runtime.ensure_search_cache_watch(&repo_path);
                runtime.file_search_cache().warm(&repo_path);
            }

            let started = std::time::Instant::now();
            let walk_root = repo_path.clone();
            let Ok(permit) = cbase_query_semaphore.acquire_owned().await else {
                return;
            };
            let indexed = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let dataset = cbase::CbaseDataset {
                    include: vec!["**/*.md".to_string()],
                    exclude: None,
                };
                cbase_index.index_project(&walk_root, &dataset)
            })
            .await;

            match indexed {
                Ok(Ok(rows)) => {
                    perf::record_backend_event(
                        "index_prewarm",
                        json!({
                            "root": repo_path.display().to_string(),
                            "cbase_files": rows.len(),
                            "cbase_ms": perf::elapsed_ms(started),
                            "fst_enqueued": is_git_repo,
                        }),
                    );
                }
                Ok(Err(err)) => {
                    tracing::debug!(root = %repo_path.display(), "cbase prewarm failed: {err}");
                }
                Err(join_err) => {
                    tracing::debug!("cbase prewarm join error: {join_err}");
                }
            }
        });
    }

    pub(crate) fn cbase_index(&self) -> &cbase::CbaseIndexCache {
        &self.cbase_index
    }

    pub(crate) fn cbase_query_semaphore(&self) -> &Arc<Semaphore> {
        &self.cbase_query_semaphore
    }

    pub(crate) fn latest_release_cache(&self) -> &Arc<LatestReleaseCache> {
        &self.latest_release_cache
    }

    pub(crate) fn pool(&self) -> &Pool<Sqlite> {
        self.runtime.db().pool()
    }

    pub(crate) fn runtime(&self) -> &LocalRuntime {
        &self.runtime
    }

    pub(crate) fn browser(&self) -> &Arc<BrowserService> {
        &self.browser
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prewarm_registry_gates_once_per_canonical_path() {
        let registry = PrewarmRegistry::default();
        let dir = tempfile::tempdir().unwrap();

        assert!(registry.first_visit(dir.path()));
        assert!(!registry.first_visit(dir.path()));

        // A non-canonical spelling of the same directory is still deduped.
        let dotted = dir.path().join(".");
        assert!(!registry.first_visit(&dotted));

        let other = tempfile::tempdir().unwrap();
        assert!(registry.first_visit(other.path()));
    }
}
