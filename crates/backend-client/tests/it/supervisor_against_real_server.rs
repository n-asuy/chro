//! End-to-end: spawn the real backend binary, wait for health, list projects.
//!
//! Runs only when `CHRO_GPUI_SERVER_BIN` points at a server binary, so CI
//! without the sibling checkout skips it silently.

use std::time::Duration;

use backend_client::{start, BackendConfig, BackendHandle, BackendPhase};

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN"]
async fn spawns_real_server_to_ready_and_lists_projects() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let _environment = super::support::real_server_environment().await;
            assert!(
                std::env::var(backend_client::process::SERVER_BIN_ENV).is_ok(),
                "set CHRO_GPUI_SERVER_BIN to run this ignored test"
            );

            let db_dir = std::env::temp_dir().join("backend-client-e2e");
            let mut config = BackendConfig::new(db_dir.join("server.db"));
            config.health_deadline = Duration::from_secs(30);

            let handle = BackendHandle::new();
            let mut process = start(config, handle.clone()).await.expect("backend starts");

            match handle.phase() {
                BackendPhase::Ready { base_url } => {
                    assert!(base_url.starts_with("http://127.0.0.1:"))
                }
                other => panic!("expected ready, got {other:?}"),
            }
            assert!(process.is_running());
            // Readiness carries no application data; the caller's first read is the
            // first projects request. A fresh database may list zero projects.
            assert!(handle.snapshot_json().get("projects").is_none());
            backend_client::native_client(process.base_url())
                .list_projects()
                .await
                .expect("projects list after readiness");
        })
        .await;
}
