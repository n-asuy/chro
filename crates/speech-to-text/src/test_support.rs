use std::path::Path;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};

/// The fake worker connects after accepting a request and waits for release.
pub struct WorkerGate {
    listener: UnixListener,
    pub path: std::path::PathBuf,
}

impl WorkerGate {
    pub fn new(directory: &Path) -> Self {
        let path = directory.join("worker-gate.sock");
        Self {
            listener: UnixListener::bind(&path).unwrap(),
            path,
        }
    }

    pub async fn requested(&self) -> UnixStream {
        tokio::time::timeout(std::time::Duration::from_secs(5), self.listener.accept())
            .await
            .expect("worker accepts request")
            .unwrap()
            .0
    }

    pub async fn release(mut worker: UnixStream) {
        // Cancellation may already have killed the worker. Either way the
        // fixture must stop holding it, without a timer or a polling loop.
        let _ = worker.write_all(b"x").await;
    }
}
