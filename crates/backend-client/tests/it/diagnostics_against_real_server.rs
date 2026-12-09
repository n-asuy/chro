//! Read-only diagnostics contract against the exact pinned original sidecar.

use std::time::Duration;

use backend_client::{start, BackendClient, BackendConfig, BackendHandle};

#[tokio::test]
#[ignore = "requires CHRO_GPUI_SERVER_BIN and an isolated database"]
async fn cli_status_decodes_from_the_pinned_sidecar() {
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
    config.binary = Some(binary.into());
    config.health_deadline = Duration::from_secs(30);
    let mut process = start(config, BackendHandle::new())
        .await
        .expect("pinned sidecar reaches ready");
    let client = BackendClient::new(process.base_url());

    let cli = client.cli_status().await.expect("typed CLI status");
    assert_eq!(cli.server_version, "0.1.47");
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
}
