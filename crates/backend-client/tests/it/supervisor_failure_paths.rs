//! Supervisor failure paths: startup must fail fast and record the failure on
//! the shared handle, both when the binary cannot be resolved and when the
//! child exits before ever becoming healthy.

use std::path::PathBuf;
use std::time::Duration;

use backend_client::{BackendConfig, BackendHandle, BackendPhase, IdentityPolicy};

fn temp_db() -> PathBuf {
    std::env::temp_dir().join("backend-client-failure-tests/server.db")
}

#[tokio::test]
async fn unresolvable_binary_reports_failed_phase() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let mut config = BackendConfig::new(temp_db());
            config.binary = Some(PathBuf::from("/nonexistent/backend-binary"));

            let handle = BackendHandle::new();
            let result = backend_client::start_with_probe_observer(config, handle.clone(), |_| {
                panic!("unresolved binaries cannot be probed")
            })
            .await;

            assert!(result.is_err());
            match handle.phase() {
                BackendPhase::Failed { error } => {
                    assert!(error.contains("not found"), "error was: {error}")
                }
                other => panic!("expected Failed, got {other:?}"),
            }
        })
        .await;
}

#[tokio::test]
async fn child_that_exits_immediately_fails_before_the_deadline() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            // The test harness rejects backend-only flags such as --host and exits
            // before binding a port. Re-executing this binary works on every platform
            // without depending on a Unix utility or starting another test suite.
            let mut config = BackendConfig::new(temp_db());
            config.binary = Some(std::env::current_exe().unwrap());
            config.health_deadline = Duration::from_secs(30);
            config.identity_policy = IdentityPolicy::UnverifiedTestFixture;

            use backend_client::{start_with_progress, BackendStartupStage};
            use std::sync::{Arc, Mutex};
            let observed = Arc::new(Mutex::new(Vec::new()));
            let observer = observed.clone();
            let handle = BackendHandle::new();
            let started = std::time::Instant::now();
            let result = start_with_progress(config, handle.clone(), move |stage| {
                observer.lock().unwrap().push(stage);
            })
            .await;
            let stages = observed.lock().unwrap();
            assert!(stages.contains(&BackendStartupStage::Resolving));
            assert!(stages.contains(&BackendStartupStage::Spawned));
            assert!(
                stages.iter().all(|stage| matches!(
                    stage,
                    BackendStartupStage::Resolving | BackendStartupStage::Spawned
                )),
                "failed children must not claim health: {stages:?}"
            );

            assert!(result.is_err());
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "must fail fast on child exit, took {:?}",
                started.elapsed()
            );
            match handle.phase() {
                BackendPhase::Failed { error } => {
                    assert!(error.contains("exited"), "error was: {error}");
                    assert!(
                        error.contains("after 3 attempts"),
                        "retry count was not reported: {error}"
                    )
                }
                other => panic!("expected Failed, got {other:?}"),
            }
        })
        .await;
}
