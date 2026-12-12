//! Exercise the real standalone boot, authentication, and global recorder.
use super::support::Changes;
use std::path::Path;

use super::support::Server;

fn event_paths(directory: &Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .flat_map(|text| {
            text.lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .collect::<Vec<_>>()
        })
        .filter_map(|event| event["props"]["path"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn standalone_boot_needs_no_api_token_and_records_the_whole_surface() {
    let directory = tempfile::tempdir().unwrap();
    let events = directory.path().join("events");
    let mut changes = Changes::new(directory.path());
    let (_server, runtime) = Server::start(directory.path(), true).await;
    let client = reqwest::Client::new();
    let health = format!("{}/health", runtime.url);
    assert_eq!(client.get(&health).send().await.unwrap().status(), 401);
    assert!(client
        .get(&health)
        .bearer_auth(&runtime.owner_token)
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    for path in ["/v1/status", "/streams/tasks", "/does-not-exist"] {
        let response = client
            .get(format!("{}{path}", runtime.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
    }
    changes
        .until(|| {
            let paths = event_paths(&events);
            ["/v1/status", "/streams/tasks", "/does-not-exist"]
                .iter()
                .all(|path| paths.iter().any(|recorded| recorded == path))
                .then_some(())
        })
        .await;
}

/// A debug server keeps its asset directory at the source path it was
/// compiled from, which does not exist on another machine or in another
/// container. `CHRO_ASSET_DIR` (set by `Server::start`) moves it, so the
/// build-default event recording lands in the profile.
#[tokio::test]
async fn a_debug_server_writes_its_assets_under_chro_asset_dir() {
    let directory = tempfile::tempdir().unwrap();
    let events = directory.path().join("dev-events");
    let mut changes = Changes::new(directory.path());
    let (_server, runtime) = Server::start(directory.path(), false).await;
    // Any recorded request will do; the status does not matter here.
    reqwest::Client::new()
        .get(format!("{}/v1/status", runtime.url))
        .bearer_auth(&runtime.owner_token)
        .send()
        .await
        .unwrap();
    changes
        .until(|| {
            event_paths(&events)
                .iter()
                .any(|path| path == "/v1/status")
                .then_some(())
        })
        .await;
}

#[test]
fn headless_recording_under_parallel_load() {
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..10 {
                    a_debug_server_writes_its_assets_under_chro_asset_dir();
                    standalone_boot_needs_no_api_token_and_records_the_whole_surface();
                }
            });
        }
    });
}
