//! Generic checks every host adapter passes, compiled with the
//! `contract-tests` feature. Each check exercises one trait through its public
//! methods only, so the in-memory reference adapter, the desktop adapters and
//! the web adapters run exactly the same assertions.
//!
//! Checks never trigger user-visible platform UI: a capability the host
//! reports is not exercised, only the ones it does not report (which must fail
//! with [`HostError::Unsupported`]). Every check is an `async fn` the
//! adapter's test drives on its own executor: native suites wrap it in
//! `futures::executor::block_on`, the browser suite awaits it in a
//! `wasm_bindgen_test`. An adapter that completes work elsewhere must wake the
//! waiting task.

use std::time::Duration;

use futures::StreamExt;

use super::*;

/// Paths every transport method rejects before any request leaves the host.
pub const NON_RELATIVE_PATHS: [&str; 5] = [
    "https://example.com/api",
    "//example.com/api",
    "//user:secret@example.com/api",
    "/api/tasks#fragment",
    "api/tasks",
];

fn write(key: &str, expected_revision: Option<&str>, bytes: &[u8]) -> StorageWrite {
    StorageWrite {
        key: key.into(),
        expected_revision: expected_revision.map(Into::into),
        bytes: bytes.to_vec(),
    }
}

fn conflict(actual_revision: Option<&str>) -> HostError {
    HostError::Conflict {
        actual_revision: actual_revision.map(Into::into),
    }
}

/// Compare-and-swap semantics for one key that is absent when the check
/// starts and absent again when it ends.
pub async fn storage_compare_and_swap<S: Storage + ?Sized>(storage: &S, key: &str) {
    assert_eq!(
        storage.load(key.into()).await,
        Ok(None),
        "the check starts from an absent key"
    );
    assert_eq!(
        storage
            .compare_and_swap(write(key, Some("r-missing"), b"lost"))
            .await,
        Err(conflict(None)),
        "expecting a revision of an absent key is a conflict with no current revision"
    );
    assert_eq!(
        storage.remove(key.into(), "r-missing".into()).await,
        Err(conflict(None)),
        "removing an absent key is a conflict with no current revision"
    );
    assert_eq!(storage.load(key.into()).await, Ok(None));

    let first = storage
        .compare_and_swap(write(key, None, b"one"))
        .await
        .expect("create");
    assert_eq!(
        storage.load(key.into()).await,
        Ok(Some(StoredValue {
            bytes: b"one".to_vec(),
            revision: first.clone(),
        }))
    );
    assert_eq!(
        storage
            .compare_and_swap(write(key, None, b"overwrite"))
            .await,
        Err(conflict(Some(&first))),
        "None means create-only, never an unconditional overwrite"
    );

    let second = storage
        .compare_and_swap(write(key, Some(&first), b"two"))
        .await
        .expect("swap");
    assert_ne!(first, second, "a new value gets a new revision");
    assert_eq!(
        storage
            .compare_and_swap(write(key, Some(&first), b"stale"))
            .await,
        Err(conflict(Some(&second)))
    );
    assert_eq!(
        storage.load(key.into()).await,
        Ok(Some(StoredValue {
            bytes: b"two".to_vec(),
            revision: second.clone(),
        })),
        "a rejected write leaves the committed value untouched"
    );

    assert_eq!(
        storage.remove(key.into(), first).await,
        Err(conflict(Some(&second)))
    );
    assert_eq!(storage.remove(key.into(), second.clone()).await, Ok(()));
    assert_eq!(storage.load(key.into()).await, Ok(None));
    assert_eq!(
        storage
            .compare_and_swap(write(key, Some(&second), b"late"))
            .await,
        Err(conflict(None)),
        "a writer holding the revision of a removed value conflicts"
    );
    assert_eq!(storage.flush().await, Ok(()));
}

/// Clock reads are monotonic, wall time is plausible, the environment is
/// populated and a deadline already passed resolves at once.
pub async fn clock_reads<C: Clock + ?Sized>(clock: &C) {
    let first = clock.monotonic();
    let second = clock.monotonic();
    assert!(second >= first, "monotonic time never goes back");
    assert!(
        clock.unix_millis() > 1_577_836_800_000,
        "wall time is milliseconds since the Unix epoch"
    );
    let environment = clock.environment();
    assert!(!environment.locale.is_empty(), "{environment:?}");
    assert!(!environment.timezone.is_empty(), "{environment:?}");
    assert_eq!(clock.sleep_until(first).await, Ok(()));
    assert_eq!(
        clock.timezone_name("Not/AZone".into(), "en".into()).await,
        Ok(None),
        "an unknown zone keeps the IANA fallback"
    );
}

/// A future deadline resolves once time reaches it. `advance` moves a
/// manual clock forward; a real clock passes a no-op and waits.
pub async fn clock_sleep_until<C: Clock + ?Sized>(clock: &C, advance: impl FnOnce(Duration)) {
    let step = Duration::from_millis(5);
    let deadline = clock.monotonic().saturating_add(step);
    let sleep = clock.sleep_until(deadline);
    advance(step);
    assert_eq!(sleep.await, Ok(()));
    assert!(clock.monotonic() >= deadline);
}

/// Every transport method validates its path before doing anything else.
pub async fn transport_rejects_non_relative_paths<T: Transport + ?Sized>(transport: &T) {
    let invalid = |result: Result<(), HostError>, method: &str, path: &str| {
        assert!(
            matches!(result, Err(HostError::InvalidInput(_))),
            "{method} accepted {path:?}: {result:?}"
        );
    };
    for path in NON_RELATIVE_PATHS {
        invalid(
            transport
                .request(Request {
                    method: Method::Get,
                    path_and_query: path.into(),
                    content_type: None,
                    body: Vec::new(),
                })
                .await
                .map(drop),
            "request",
            path,
        );
        invalid(
            transport.subscribe(path.into()).await.map(drop),
            "subscribe",
            path,
        );
        invalid(
            transport.connect(path.into()).await.map(drop),
            "connect",
            path,
        );
        invalid(transport.asset(path.into()).await.map(drop), "asset", path);
    }
}

fn file_operations(token: Handle) -> [FileOperation; 5] {
    [
        FileOperation::Read { token },
        FileOperation::Metadata { token },
        FileOperation::Reveal { token },
        FileOperation::List { token },
        FileOperation::Release { token },
    ]
}

/// A token the host never issued is stale for every file operation, or
/// unsupported when the host cannot pick files at all.
pub async fn interaction_rejects_unknown_file_tokens<I: Interaction + ?Sized>(
    interaction: &I,
    capabilities: &[Capability],
) {
    let token = Handle(u64::MAX);
    let expected = if capabilities.contains(&Capability::FilePick)
        || capabilities.contains(&Capability::DirectoryPick)
    {
        HostError::StaleHandle(token)
    } else {
        HostError::Unsupported
    };
    for operation in file_operations(token) {
        assert_eq!(
            interaction.file(operation.clone()).await,
            Err(expected.clone()),
            "{operation:?}"
        );
    }
}

/// A live token reads its file until released; afterwards every operation
/// on it is stale. The caller obtains `token` through the adapter's picking
/// path for a file holding exactly `contents`.
pub async fn interaction_file_token_lifecycle<I: Interaction + ?Sized>(
    interaction: &I,
    token: Handle,
    contents: &[u8],
) {
    assert_eq!(
        interaction.file(FileOperation::Read { token }).await,
        Ok(FileResult::Bytes(contents.to_vec()))
    );
    assert!(matches!(
        interaction.file(FileOperation::Metadata { token }).await,
        Ok(FileResult::Metadata { length, .. }) if length == contents.len() as u64
    ));
    assert_eq!(
        interaction.file(FileOperation::Release { token }).await,
        Ok(FileResult::Done)
    );
    for operation in file_operations(token) {
        assert_eq!(
            interaction.file(operation.clone()).await,
            Err(HostError::StaleHandle(token)),
            "{operation:?} after release"
        );
    }
}

/// Operations behind a capability the host does not report are visible
/// `Unsupported` errors, never empty successes.
pub async fn interaction_respects_capabilities<I: Interaction + ?Sized>(
    interaction: &I,
    capabilities: &[Capability],
) {
    let absent = |capability| !capabilities.contains(&capability);
    if absent(Capability::ClipboardRead) {
        assert_eq!(
            interaction.read_clipboard().await,
            Err(HostError::Unsupported)
        );
    }
    if absent(Capability::ClipboardWrite) {
        assert_eq!(
            interaction
                .write_clipboard(Clipboard {
                    text: Some("text".into()),
                    files: Vec::new(),
                })
                .await,
            Err(HostError::Unsupported)
        );
    }
    if absent(Capability::FilePick) {
        assert_eq!(
            interaction
                .pick(PickRequest {
                    title: "Attach".into(),
                    kind: PickKind::Files {
                        multiple: true,
                        mime_types: Vec::new(),
                    },
                })
                .await,
            Err(HostError::Unsupported)
        );
    }
    if absent(Capability::DirectoryPick) {
        assert_eq!(
            interaction
                .pick(PickRequest {
                    title: "Folder".into(),
                    kind: PickKind::Directory,
                })
                .await,
            Err(HostError::Unsupported)
        );
    }
    if absent(Capability::ExternalApp) {
        assert_eq!(
            interaction
                .open_external(ExternalTarget::Workspace {
                    server_path: "/work".into(),
                    application: "editor".into(),
                })
                .await,
            Err(HostError::Unsupported)
        );
    }
    if absent(Capability::FilePick) {
        assert_eq!(
            interaction.grant_paths(vec!["/work/notes.md".into()]).await,
            Err(HostError::Unsupported),
            "a host that picks no files grants no paths"
        );
    }
}

/// A granted directory lists its children by name, each with a live token
/// of its own; listing a file token is invalid input. The caller grants
/// `directory`, which holds exactly the entries `expected` names (with
/// whether each is a directory).
pub async fn interaction_directory_tokens<I: Interaction + ?Sized>(
    interaction: &I,
    directory: String,
    expected: &[(&str, bool)],
) {
    let granted = interaction
        .grant_paths(vec![directory])
        .await
        .expect("grant the directory");
    let [root] = granted.as_slice() else {
        panic!("one granted entry per path: {granted:?}");
    };
    assert!(root.directory, "a granted directory reports itself as one");
    let entries = match interaction
        .file(FileOperation::List {
            token: root.file.token,
        })
        .await
    {
        Ok(FileResult::Entries(entries)) => entries,
        other => panic!("listing a directory token: {other:?}"),
    };
    let listed: Vec<(&str, bool)> = entries
        .iter()
        .map(|entry| (entry.file.name.as_str(), entry.directory))
        .collect();
    assert_eq!(listed, expected, "children in name order");
    for entry in entries.iter().filter(|entry| !entry.directory) {
        assert!(matches!(
            interaction
                .file(FileOperation::List {
                    token: entry.file.token
                })
                .await,
            Err(HostError::InvalidInput(_))
        ));
        assert!(matches!(
            interaction
                .file(FileOperation::Read {
                    token: entry.file.token
                })
                .await,
            Ok(FileResult::Bytes(_))
        ));
    }
}

/// Handles are monotonic and never reused; a closed or never-issued handle
/// is stale for every terminal operation, and closing ends the event stream
/// with an exit event.
pub async fn terminals_reject_stale_handles<T: Terminals + ?Sized>(terminals: &T, spec: PtySpec) {
    let (first, mut events) = terminals.spawn_pty(spec.clone()).await.expect("spawn");
    assert_eq!(terminals.close_pty(first).await, Ok(()));
    let mut exited = false;
    while let Some(event) = events.next().await {
        match event {
            Ok(PtyEvent::Exit(_)) => exited = true,
            Ok(PtyEvent::Output(_)) => assert!(!exited, "no output after exit"),
            Err(error) => panic!("terminal stream failed: {error}"),
        }
    }
    assert!(
        exited,
        "closing a terminal reports its exit before the stream ends"
    );

    for result in [
        terminals.write_pty(first, b"x".to_vec()).await,
        terminals.resize_pty(first, 100, 30).await,
        terminals.close_pty(first).await,
    ] {
        assert_eq!(result, Err(HostError::StaleHandle(first)));
    }

    let never_issued = Handle(u64::MAX);
    assert_eq!(
        terminals.write_pty(never_issued, b"x".to_vec()).await,
        Err(HostError::StaleHandle(never_issued))
    );

    let (second, _second_events) = terminals.spawn_pty(spec).await.expect("respawn");
    assert!(second.0 > first.0, "handles are monotonic and never reused");
    assert_eq!(terminals.close_pty(second).await, Ok(()));
}

/// Spawning is unsupported when the host does not report PTYs.
pub async fn terminals_respect_capabilities<T: Terminals + ?Sized>(
    terminals: &T,
    capabilities: &[Capability],
    spec: PtySpec,
) {
    if !capabilities.contains(&Capability::Pty) {
        assert!(matches!(
            terminals.spawn_pty(spec).await,
            Err(HostError::Unsupported)
        ));
    }
}

/// Child surfaces are unsupported when the host does not report them.
pub async fn surfaces_respect_capabilities<S: Surfaces + ?Sized>(
    surfaces: &S,
    capabilities: &[Capability],
    spec: SurfaceSpec,
) {
    if !capabilities.contains(&Capability::ChildSurface) {
        assert!(matches!(
            surfaces.create_surface(spec).await,
            Err(HostError::Unsupported)
        ));
    }
}

/// Speech and screen capture are unsupported when not reported.
pub async fn media_respects_capabilities<M: Media + ?Sized>(
    media: &M,
    capabilities: &[Capability],
) {
    if !capabilities.contains(&Capability::Speech) {
        assert_eq!(
            media.voice(VoiceCommand::ProbeStatus).await,
            Err(HostError::Unsupported)
        );
    }
    if !capabilities.contains(&Capability::ScreenCapture) {
        assert_eq!(
            media.capture_screen(None).await,
            Err(HostError::Unsupported)
        );
    }
}

/// Lifecycle actions and notifications behind a capability the runtime does
/// not report are unsupported.
pub async fn runtime_respects_capabilities<R: Runtime + ?Sized>(runtime: &R) {
    let capabilities = runtime.capabilities();
    let absent = |capability| !capabilities.contains(&capability);
    let gated = [
        (Capability::Update, Lifecycle::CheckUpdate),
        (Capability::Update, Lifecycle::DownloadUpdate),
        (Capability::Update, Lifecycle::InstallUpdate),
        (Capability::CliInstall, Lifecycle::RegisterCli),
        (Capability::CliInstall, Lifecycle::UnregisterCli),
        (Capability::EdgeWindow, Lifecycle::HideToEdge),
        (Capability::EdgeWindow, Lifecycle::RestoreFromEdge),
        (
            Capability::EdgeWindow,
            Lifecycle::SetEdgeWindow { enabled: true },
        ),
    ];
    for (capability, action) in gated {
        if absent(capability) {
            assert_eq!(
                runtime.lifecycle(action.clone()).await,
                Err(HostError::Unsupported),
                "{action:?} without {capability:?}"
            );
        }
    }
    if absent(Capability::Notification) {
        assert_eq!(
            runtime
                .notify(Notification {
                    key: "contract".into(),
                    title: "Title".into(),
                    body: "Body".into(),
                    route: "/".into(),
                    sound: false,
                })
                .await,
            Err(HostError::Unsupported)
        );
    }
}

/// One event subscriber per host view. An accepted subscription's first
/// event is the backend's current status ([`HostEvent::BackendStatus`]); a
/// duplicate yields one `InvalidInput` and ends; after the first subscriber
/// drops, a new one is accepted, told the status, and stays open.
pub async fn runtime_events_allow_one_subscriber<R: Runtime + ?Sized>(runtime: &R) {
    let mut first = runtime.events();
    assert_backend_status(first.next().await, "the first subscription");
    let mut duplicate = runtime.events();
    assert!(matches!(
        duplicate.next().await,
        Some(Err(HostError::InvalidInput(_)))
    ));
    assert!(duplicate.next().await.is_none());
    drop(first);

    let mut replacement = runtime.events();
    assert_backend_status(replacement.next().await, "the replacement subscription");
    assert!(
        futures::FutureExt::now_or_never(replacement.next()).is_none(),
        "the replacement subscription is open and waiting"
    );
}

fn assert_backend_status(event: Option<Result<HostEvent, HostError>>, subscription: &str) {
    match event {
        Some(Ok(HostEvent::BackendStatus { phase, .. })) => assert!(
            [
                BACKEND_IDLE,
                BACKEND_STARTING,
                BACKEND_READY,
                BACKEND_FAILED
            ]
            .contains(&phase.as_str()),
            "{subscription} reports a known backend phase, not {phase:?}"
        ),
        other => panic!("{subscription} starts with the backend's status, not {other:?}"),
    }
}
