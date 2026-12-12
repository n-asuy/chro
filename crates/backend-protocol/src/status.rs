//! Thread-safe backend status shared between the supervisor task, the GUI,
//! and the local API. Same publish/read pattern as the app's `SharedApiState`.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::identity::VerifiedServerIdentity;

/// Lifecycle of the managed backend process.
#[derive(Debug, Clone, PartialEq)]
pub enum BackendPhase {
    /// Nothing started yet (initial state).
    Idle,
    /// Binary resolved, child spawned or spawning, health not yet confirmed.
    Starting,
    /// Health check passed; `base_url` is serving.
    Ready { base_url: String },
    /// Startup failed; the message is user-facing.
    Failed { error: String },
}

#[derive(Debug, Clone)]
struct StatusInner {
    phase: BackendPhase,
    identity: Option<VerifiedServerIdentity>,
}

/// Concrete status snapshot consumed by the native shell. Serialization is
/// kept at the outer local-API boundary so backend lifecycle changes cannot be
/// hidden inside an untyped JSON object. Application data such as the
/// project list is not lifecycle status; readers fetch it themselves.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendStatusSnapshot {
    pub phase: BackendPhase,
    pub identity: Option<VerifiedServerIdentity>,
}

/// Cloneable handle to the current backend status.
#[derive(Clone)]
pub struct BackendHandle {
    inner: Arc<Mutex<StatusInner>>,
}

impl Default for BackendHandle {
    fn default() -> Self {
        BackendHandle {
            inner: Arc::new(Mutex::new(StatusInner {
                phase: BackendPhase::Idle,
                identity: None,
            })),
        }
    }
}

impl BackendHandle {
    pub fn new() -> BackendHandle {
        BackendHandle::default()
    }

    pub fn set_phase(&self, phase: BackendPhase) {
        self.inner.lock().unwrap().phase = phase;
    }

    pub fn set_verified_identity(&self, identity: VerifiedServerIdentity) {
        self.inner.lock().unwrap().identity = Some(identity);
    }

    pub fn phase(&self) -> BackendPhase {
        self.inner.lock().unwrap().phase.clone()
    }

    pub fn snapshot(&self) -> BackendStatusSnapshot {
        let inner = self.inner.lock().unwrap();
        BackendStatusSnapshot {
            phase: inner.phase.clone(),
            identity: inner.identity.clone(),
        }
    }

    /// JSON snapshot served over the local API (`GET /api/v1/backend`).
    pub fn snapshot_json(&self) -> Value {
        let snapshot = self.snapshot();
        let (phase, base_url, error) = match &snapshot.phase {
            BackendPhase::Idle => ("idle", None, None),
            BackendPhase::Starting => ("starting", None, None),
            BackendPhase::Ready { base_url } => ("ready", Some(base_url.clone()), None),
            BackendPhase::Failed { error } => ("failed", None, Some(error.clone())),
        };
        json!({
            "phase": phase,
            "base_url": base_url,
            "error": error,
            "identity": snapshot.identity,
            "contract": {
                "source_commit": server_contract::SOURCE_COMMIT,
                "server_version": snapshot.identity.as_ref().map(|identity| identity.server_version.as_str()).unwrap_or_default(),
                "revision": server_contract::CONTRACT_REV,
                "routes": server_contract::catalog().routes.len(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reflects_phase_transitions() {
        let handle = BackendHandle::new();
        assert_eq!(handle.snapshot_json()["phase"], "idle");

        handle.set_phase(BackendPhase::Starting);
        assert_eq!(handle.snapshot_json()["phase"], "starting");

        handle.set_phase(BackendPhase::Ready {
            base_url: "http://127.0.0.1:4300".into(),
        });
        let snapshot = handle.snapshot_json();
        assert_eq!(snapshot["phase"], "ready");
        assert_eq!(snapshot["base_url"], "http://127.0.0.1:4300");
        assert_eq!(snapshot["error"], Value::Null);
        assert_eq!(snapshot["identity"], Value::Null);
        assert_eq!(
            snapshot["contract"]["routes"],
            server_contract::catalog().routes.len()
        );

        handle.set_phase(BackendPhase::Failed {
            error: "boom".into(),
        });
        assert_eq!(handle.snapshot_json()["error"], "boom");
    }
}
