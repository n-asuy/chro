//! Config writes report persistence failures through the runtime seam.
#[tokio::test]
async fn config_updates_persist_and_report_unwritable_destinations() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    // Local storage is the only bootstrap input; agent and phone identities
    // belong to their own authenticated boundaries.
    let runtime = local_runtime::LocalRuntime::bootstrap(local_runtime::RuntimeOptions {
        db_path: Some(temp.path().join("test.db")),
        chats_dir: None,
    })
    .await
    .unwrap();
    let before = runtime.current_config().await;
    let updated = runtime
        .update_config(|config| config.show_hidden_entries = !before.show_hidden_entries)
        .await
        .unwrap();
    assert_eq!(
        runtime.current_config().await.show_hidden_entries,
        updated.show_hidden_entries
    );
    let path = temp.path().join("config.json");
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["show_hidden_entries"], updated.show_hidden_entries);

    // A directory cannot be atomically replaced by a config file. This also
    // works when permission bits would be ineffective (e.g. privileged CI).
    std::fs::rename(&path, temp.path().join("saved-config.json")).unwrap();
    std::fs::create_dir(&path).unwrap();
    let result = runtime
        .update_config(|config| config.show_hidden_entries = before.show_hidden_entries)
        .await;
    assert!(
        result.is_err(),
        "a failed save must not be acknowledged as persisted"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(temp.path().join("saved-config.json")).unwrap())
            .unwrap();
    assert_eq!(
        saved["show_hidden_entries"], updated.show_hidden_entries,
        "the last persisted config is intact"
    );
}

/// Chats live beside the database unless the server names their folder.
#[tokio::test]
async fn chats_root_is_beside_the_database_unless_given() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    let beside = local_runtime::LocalRuntime::bootstrap(local_runtime::RuntimeOptions {
        db_path: Some(temp.path().join("beside.db")),
        chats_dir: None,
    })
    .await
    .unwrap();
    assert_eq!(beside.chats_root(), temp.path().join("chats"));

    let documents = temp.path().join("Documents").join("Chro");
    let given = local_runtime::LocalRuntime::bootstrap(local_runtime::RuntimeOptions {
        db_path: Some(temp.path().join("given.db")),
        chats_dir: Some(documents.clone()),
    })
    .await
    .unwrap();
    assert_eq!(given.chats_root(), documents);
}
