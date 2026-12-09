//! The remote host registry: records in `remote-hosts.json`, keys in the
//! credential store, status from a probe of the host's API.

use std::sync::Arc;

use local_runtime::remote_host::RemoteHosts;
use server_contract::{RemoteHostProtocol, RemoteHostStatus, UpdateRemoteHost};

use super::{fake_hermes::FakeHermes, support::MemoryCredentials};

fn registry(dir: &tempfile::TempDir) -> (RemoteHosts, Arc<MemoryCredentials>) {
    let credentials = Arc::new(MemoryCredentials::default());
    (
        RemoteHosts::new(dir.path().join("remote-hosts.json"), credentials.clone()),
        credentials,
    )
}

#[tokio::test]
async fn hosts_are_saved_without_their_keys_and_the_keys_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHermes::start("sk-first").await;
    let (hosts, credentials) = registry(&dir);

    let added = hosts.add(" ops-box ", &host.url, "sk-first").await.unwrap();
    assert_eq!(added.name, "ops-box");
    assert_eq!(added.protocol, RemoteHostProtocol::HermesApi);
    assert!(added.enabled);
    assert_eq!(added.status, RemoteHostStatus::Connected);

    let file = std::fs::read_to_string(dir.path().join("remote-hosts.json")).unwrap();
    assert!(file.contains("ops-box") && file.contains("hermes_api"));
    assert!(
        !file.contains("sk-first"),
        "the key never enters the registry file"
    );
    let stored = credentials.stored();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].0.service.starts_with("chro-remote-host"));
    assert_eq!(stored[0].0.account, added.id.to_string());
    assert_eq!(stored[0].1, "sk-first");

    // Another registry on the same file and store sees the same host.
    let reloaded = RemoteHosts::new(dir.path().join("remote-hosts.json"), credentials.clone());
    let record = reloaded.get(added.id).unwrap().unwrap();
    assert_eq!(record.base_url, format!("{}/", host.url));
    assert_eq!(reloaded.key(added.id).await.unwrap(), "sk-first");
    for name in [
        "OPS-BOX",
        "ops-box",
        &added.id.to_string(),
        &format!("host:{}", added.id),
    ] {
        assert_eq!(
            reloaded.find(name).unwrap().map(|h| h.id),
            Some(added.id),
            "{name}"
        );
    }
    assert!(reloaded.find("other").unwrap().is_none());

    // A new key is probed before it replaces the old one.
    host.set_key("sk-second");
    assert_eq!(reloaded.status(&record).await, RemoteHostStatus::NeedsAuth);
    let refused = reloaded
        .update(
            added.id,
            UpdateRemoteHost {
                key: Some("sk-wrong".into()),
                ..UpdateRemoteHost::default()
            },
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(reloaded.key(added.id).await.unwrap(), "sk-first");
    let updated = reloaded
        .update(
            added.id,
            UpdateRemoteHost {
                name: Some("ops".into()),
                key: Some("sk-second".into()),
                enabled: Some(false),
                ..UpdateRemoteHost::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (updated.name.as_str(), updated.enabled, updated.status),
        ("ops", false, RemoteHostStatus::Connected)
    );
    assert_eq!(reloaded.key(added.id).await.unwrap(), "sk-second");

    reloaded.remove(added.id).await.unwrap();
    assert!(reloaded.list().unwrap().is_empty());
    assert!(
        credentials.stored().is_empty(),
        "the key goes with the host"
    );
    assert!(reloaded.remove(added.id).await.is_err());
}

#[tokio::test]
async fn the_probe_tells_connected_offline_and_needs_auth_apart() {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHermes::start("sk-key").await;
    let (hosts, credentials) = registry(&dir);
    let added = hosts.add("box", &host.url, "sk-key").await.unwrap();
    let record = hosts.get(added.id).unwrap().unwrap();
    assert_eq!(hosts.status(&record).await, RemoteHostStatus::Connected);

    host.set_key("sk-rotated");
    assert_eq!(hosts.status(&record).await, RemoteHostStatus::NeedsAuth);
    host.set_key("sk-key");

    // Something answers, but not with the runs API.
    host.advertise_runs_api(false);
    assert_eq!(hosts.status(&record).await, RemoteHostStatus::Offline);
    host.advertise_runs_api(true);

    // A Hermes older than 0.23 answers, but cannot run chro's turns.
    host.answer_as_outdated(true);
    assert_eq!(hosts.status(&record).await, RemoteHostStatus::NeedsUpdate);
    host.answer_as_outdated(false);

    let listed = hosts.list_with_status().await.unwrap();
    assert_eq!(listed[0].status, RemoteHostStatus::Connected);

    host.go_offline();
    assert_eq!(hosts.status(&record).await, RemoteHostStatus::Offline);

    // A host whose key is gone needs one before anything else.
    for (identity, _) in credentials.stored() {
        local_runtime::credentials::CredentialStore::delete(credentials.as_ref(), &identity)
            .unwrap();
    }
    assert_eq!(hosts.status(&record).await, RemoteHostStatus::NeedsAuth);
}

#[tokio::test]
async fn a_host_is_saved_only_when_it_answers_with_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHermes::start("sk-key").await;
    let (hosts, credentials) = registry(&dir);

    let wrong_key = hosts.add("box", &host.url, "sk-wrong").await.unwrap_err();
    assert!(
        wrong_key.to_string().contains("refused the API key"),
        "{wrong_key}"
    );
    let nobody = hosts
        .add("box", "http://127.0.0.1:9", "sk-key")
        .await
        .unwrap_err();
    assert!(nobody.to_string().contains("did not answer"), "{nobody}");
    host.answer_as_outdated(true);
    let outdated = hosts.add("box", &host.url, "sk-key").await.unwrap_err();
    assert!(outdated.to_string().contains("Update Hermes"), "{outdated}");
    host.answer_as_outdated(false);
    for (name, url, key) in [
        ("", host.url.as_str(), "sk-key"),
        ("cloud", host.url.as_str(), "sk-key"),
        ("box", "ftp://example.test", "sk-key"),
        ("box", host.url.as_str(), "  "),
    ] {
        assert!(hosts.add(name, url, key).await.is_err(), "{name} {url}");
    }
    assert!(hosts.list().unwrap().is_empty());
    assert!(credentials.stored().is_empty());

    hosts.add("box", &host.url, "sk-key").await.unwrap();
    let duplicate = hosts.add("BOX", &host.url, "sk-key").await.unwrap_err();
    assert!(
        duplicate.to_string().contains("already named"),
        "{duplicate}"
    );
    assert_eq!(hosts.list().unwrap().len(), 1);
}
