// Real-server tests share environment inherited by their child processes.
// Restore it before the next test, including when a test panics.
static REAL_SERVER_ENVIRONMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct RealServerEnvironment {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

pub async fn real_server_environment() -> RealServerEnvironment {
    let guard = REAL_SERVER_ENVIRONMENT.lock().await;
    RealServerEnvironment {
        _guard: guard,
        saved: ["CHRO_CONFIG_DIR", "CHRO_CONFIG_PATH", "POSTHOG_API_KEY"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect(),
    }
}

impl Drop for RealServerEnvironment {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// Bind before spawning so callers can send requests immediately.
pub async fn serve(router: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://{address}"), server)
}

#[derive(Clone)]
pub struct RequestGate {
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

pub struct DelayedRequests {
    entered: tokio::sync::mpsc::UnboundedReceiver<()>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

pub fn delayed_requests() -> (RequestGate, DelayedRequests) {
    let (entered, received) = tokio::sync::mpsc::unbounded_channel();
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    (
        RequestGate {
            entered,
            release: release.clone(),
        },
        DelayedRequests {
            entered: received,
            release,
        },
    )
}

impl RequestGate {
    pub async fn wait(&self) {
        self.entered.send(()).unwrap();
        self.release.notified().await;
    }
}

impl DelayedRequests {
    pub async fn complete_after<F: std::future::Future>(
        mut self,
        requests: usize,
        elapsed: std::time::Duration,
        work: F,
    ) -> F::Output {
        tokio::pin!(work);
        // Keep real time while sockets connect; pause only once every handler
        // has received its request and is waiting for the release event.
        tokio::select! {
            _ = &mut work => panic!("requests completed before the server released them"),
            _ = async {
                for _ in 0..requests {
                    self.entered.recv().await.expect("request reached the server");
                }
            } => {}
        }
        tokio::time::pause();
        tokio::time::advance(elapsed).await;
        self.release.notify_waiters();
        tokio::time::resume();
        work.await
    }
}

/// Raw-path fixtures exercise the same patch producer used by the live client.
pub fn subscribe(
    base: &str,
    path: &str,
    root: serde_json::Value,
) -> backend_api::rt::sync::mpsc::UnboundedReceiver<backend_client::StreamEvent> {
    backend_client::native_client(base).patch_feed(path.to_owned(), root)
}
