//! Read-only diagnostics contract against a compatible standalone server.

use std::time::Duration;

use backend_client::{start, BackendConfig, BackendHandle};

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN and an isolated database"]
async fn cli_status_reports_the_running_server_version() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let _environment = super::support::real_server_environment().await;
            let binary = std::env::var_os(backend_client::process::SERVER_BIN_ENV)
                .expect("set CHRO_GPUI_SERVER_BIN to run this ignored test");
            assert!(
                std::env::var_os(backend_client::process::SERVER_DB_ENV).is_none(),
                "unset CHRO_GPUI_SERVER_DB so the ignored test can isolate its database"
            );

            let temp = tempfile::tempdir().expect("isolated diagnostics sidecar store");
            std::env::set_var("CHRO_CONFIG_DIR", temp.path().join("config"));
            std::env::remove_var("CHRO_CONFIG_PATH");
            std::env::remove_var("POSTHOG_API_KEY");

            let mut config = BackendConfig::new(temp.path().join("server.db"));
            let expected_version =
                backend_client::identity::query_server_version(std::path::Path::new(&binary))
                    .expect("server executable version");
            config.binary = Some(binary.into());
            config.health_deadline = Duration::from_secs(30);
            let mut process = start(config, BackendHandle::new())
                .await
                .expect("compatible server reaches ready");
            let client = backend_client::native_client(process.base_url());

            let cli = client.cli_status().await.expect("typed CLI status");
            assert_eq!(cli.server_version, expected_version);
            assert!(
                cli.agents.len() >= 3,
                "all original agent families are reported"
            );
            for agent in &cli.agents {
                assert!(!agent.name.trim().is_empty());
                assert!(!agent.install_hint.trim().is_empty());
                if agent.found {
                    assert!(agent.path.as_deref().is_some_and(|path| !path.is_empty()));
                    assert!(agent
                        .source
                        .as_deref()
                        .is_some_and(|source| !source.is_empty()));
                }
            }

            process
                .shutdown()
                .await
                .expect("diagnostics sidecar shutdown");
        })
        .await;
}
