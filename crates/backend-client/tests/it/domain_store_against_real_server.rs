//! Black-box proof that the original sidecar is the only domain-store owner.
//!
//! The fixture takes an exclusive SQLite lock before launch, verifies that the
//! backend remains in starting instead of presenting a false-ready state,
//! releases the lock, confirms recovery, and then checks the schema created by
//! the sidecar. It runs only when an explicitly pinned server binary is
//! supplied.

use std::sync::mpsc;
use std::time::Duration;

use backend_client::{start_with_probe_observer, BackendConfig, BackendHandle, BackendPhase};
use rusqlite::Connection;

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN and an isolated database"]
async fn sidecar_exclusively_opens_migrates_and_waits_for_the_domain_store() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let _environment = super::support::real_server_environment().await;
            let binary = std::env::var(backend_client::process::SERVER_BIN_ENV)
                .expect("set CHRO_GPUI_SERVER_BIN to run this ignored test");
            assert!(
                std::env::var_os(backend_client::process::SERVER_DB_ENV).is_none(),
                "unset CHRO_GPUI_SERVER_DB so the ignored test can isolate its database"
            );

            let temp = tempfile::tempdir().expect("temporary domain-store directory");
            let db_path = temp.path().join("server.db");
            let (locked_tx, locked_rx) = mpsc::sync_channel(1);
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            let lock_path = db_path.clone();
            let locker = std::thread::spawn(move || {
                let connection = Connection::open(lock_path).expect("open lock fixture");
                connection
                    .execute_batch("CREATE TABLE lock_fixture(value INTEGER); BEGIN EXCLUSIVE;")
                    .expect("acquire exclusive database lock");
                locked_tx.send(()).expect("publish acquired lock");
                release_rx.recv().expect("receive lock release");
                connection.execute_batch("COMMIT;").expect("release lock");
            });
            locked_rx.recv().expect("wait for exclusive lock");

            let mut config = BackendConfig::new(db_path.clone());
            config.binary = Some(binary.into());
            config.health_deadline = Duration::from_secs(30);
            let handle = BackendHandle::new();
            let (probed, mut probes) = tokio::sync::mpsc::unbounded_channel();
            let start_task = tokio::spawn(start_with_probe_observer(
                config,
                handle.clone(),
                move |healthy| {
                    let _ = probed.send(healthy);
                },
            ));
            assert!(
                !tokio::time::timeout(Duration::from_secs(30), probes.recv())
                    .await
                    .expect("startup probes the locked server")
                    .expect("startup observer remains open")
            );
            assert!(
                !start_task.is_finished(),
                "sidecar must not report ready while its authoritative DB is locked"
            );
            assert!(matches!(handle.phase(), BackendPhase::Starting));
            release_tx.send(()).expect("release exclusive lock");
            locker.join().expect("lock fixture exits");
            let mut process = tokio::time::timeout(Duration::from_secs(30), start_task)
                .await
                .expect("sidecar recovers after lock release")
                .expect("startup task joins")
                .expect("sidecar reaches ready");
            assert!(process.is_running());
            assert!(matches!(handle.phase(), BackendPhase::Ready { .. }));

            let connection =
                Connection::open_with_flags(&db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .expect("read sidecar-created schema");
            for table in [
                "project_records",
                "task_records",
                "task_runs",
                "task_sessions",
                "task_merges",
            ] {
                let exists: bool = connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                        [table],
                        |row| row.get(0),
                    )
                    .expect("query sidecar schema");
                assert!(exists, "sidecar did not migrate required table {table}");
            }
        })
        .await;
}
