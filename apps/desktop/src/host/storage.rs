//! Local UI preference storage. Versioned logical keys map to the files the
//! desktop has always written in the app data directory, so profiles keep
//! their names and recovery paths. Every write replaces its file atomically
//! (temporary file, fsync, rename) and keeps the replaced file's permissions;
//! a file the writer creates gets the mode its key asks for.
//!
//! One worker thread owns the files: it serializes compare-and-swap writers,
//! answers loads after every earlier write, and resolves `flush` only when
//! everything queued before it has committed.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use futures::channel::oneshot;
use ui_core::host::{HostError, HostFuture, Storage, StorageWrite, StoredValue};

/// File behind `workspace-ui/v1`.
pub(crate) const WORKSPACE_UI_FILE: &str = "workspace-ui-v2.json";
/// File behind `window-state/v1`.
pub(crate) const WINDOW_STATE_FILE: &str = "window-state-v1.json";
/// File behind `beta-features/v1`.
pub(crate) const BETA_FEATURES_FILE: &str = "beta-features.json";
/// File behind `edge-prefs/v1`: the edge toolbar's preferences.
pub(crate) const EDGE_PREFERENCES_FILE: &str = "edge-prefs.json";
/// File behind `settings/v1`: the app settings document.
pub(crate) const SETTINGS_FILE: &str = "settings.json";
/// File behind `workspace-ui-recovery/v1`: the last unreadable workspace UI
/// document.
pub(crate) const WORKSPACE_UI_RECOVERY_FILE: &str = "workspace-ui.recovery.json";

/// Permissions for a file the atomic writer creates. A file that already
/// exists keeps its own permissions whatever its writer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NewFileMode {
    /// The process default (on Unix, 0666 less the umask).
    Default,
    /// Readable and writable by the owner only (0600 on Unix). Windows
    /// already limits the per-user app data directory to its user.
    OwnerOnly,
}

const KEYS: [(&str, &str, NewFileMode); 6] = [
    ("settings/v1", SETTINGS_FILE, NewFileMode::Default),
    ("edge-prefs/v1", EDGE_PREFERENCES_FILE, NewFileMode::Default),
    ("workspace-ui/v1", WORKSPACE_UI_FILE, NewFileMode::Default),
    (
        "workspace-ui-recovery/v1",
        WORKSPACE_UI_RECOVERY_FILE,
        NewFileMode::Default,
    ),
    ("window-state/v1", WINDOW_STATE_FILE, NewFileMode::Default),
    (
        "beta-features/v1",
        BETA_FEATURES_FILE,
        NewFileMode::OwnerOnly,
    ),
];

fn key_file(key: &str) -> Result<(&'static str, NewFileMode), HostError> {
    KEYS.iter()
        .find(|(known, _, _)| *known == key)
        .map(|(_, file, mode)| (*file, *mode))
        .ok_or_else(|| HostError::InvalidInput(format!("unknown storage key {key:?}")))
}

/// Replaces `path` with `bytes` so a reader sees either the old or the new
/// file, never a partial one. The parent directory is created when missing,
/// the data is synced before the rename, an existing file's permissions
/// carry over to its replacement and a new file gets `new_file_mode`.
pub(crate) fn replace_file_atomically(
    path: &Path,
    bytes: &[u8],
    new_file_mode: NewFileMode,
) -> io::Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no parent directory", path.display()),
        )
    })?;
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state");
    let temporary = parent.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if new_file_mode == NewFileMode::OwnerOnly {
            use std::os::unix::fs::OpenOptionsExt as _;
            // Never readable by others, not even before the permissions
            // below are settled.
            options.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = new_file_mode;
        let mut file = options.open(&temporary)?;
        #[cfg(unix)]
        match fs::metadata(path) {
            Ok(existing) => file.set_permissions(existing.permissions())?,
            // The umask may have narrowed the creation mode; set it exactly.
            Err(_) if new_file_mode == NewFileMode::OwnerOnly => {
                use std::os::unix::fs::PermissionsExt as _;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            Err(_) => {}
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Content revision: equal bytes always carry equal revisions, so a writer
/// that loaded a value can be checked against the file on disk even when
/// another process wrote it. FNV-1a keeps the value stable across builds.
fn revision(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}-{}", bytes.len())
}

fn host_error(error: io::Error) -> HostError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => HostError::Denied,
        _ => HostError::Io(error.to_string()),
    }
}

type Reply<T> = oneshot::Sender<Result<T, HostError>>;

enum Command {
    Load(String, Reply<Option<StoredValue>>),
    Swap(StorageWrite, Reply<String>),
    Remove(String, String, Reply<()>),
    Flush(Reply<()>),
}

/// Handle to the storage worker. Clones share one worker, so every window
/// of the process goes through the same writer.
#[derive(Clone)]
pub(crate) struct DesktopStorage {
    commands: crossbeam_channel::Sender<Command>,
}

impl DesktopStorage {
    /// The process-wide storage over the profile's app data directory.
    pub(crate) fn shared() -> Self {
        static SHARED: OnceLock<DesktopStorage> = OnceLock::new();
        SHARED
            .get_or_init(|| Self::open(settings::app_data_dir()))
            .clone()
    }

    /// Storage over `directory`. The worker stops when the last handle drops.
    pub(crate) fn open(directory: PathBuf) -> Self {
        let (commands, receiver) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("chro-host-storage".into())
            .spawn(move || Worker { directory }.run(receiver))
            .expect("spawn host storage worker");
        Self { commands }
    }

    fn submit<T: 'static>(&self, command: impl FnOnce(Reply<T>) -> Command) -> HostFuture<T> {
        let (reply, receiver) = oneshot::channel();
        // A stopped worker drops the reply sender, which resolves the future
        // as cancelled below.
        let _ = self.commands.send(command(reply));
        Box::pin(async move { receiver.await.unwrap_or(Err(HostError::Cancelled)) })
    }
}

impl Storage for DesktopStorage {
    fn load(&self, key: String) -> HostFuture<Option<StoredValue>> {
        self.submit(|reply| Command::Load(key, reply))
    }

    fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String> {
        self.submit(|reply| Command::Swap(write, reply))
    }

    fn remove(&self, key: String, expected_revision: String) -> HostFuture<()> {
        self.submit(|reply| Command::Remove(key, expected_revision, reply))
    }

    fn flush(&self) -> HostFuture<()> {
        self.submit(Command::Flush)
    }
}

struct Worker {
    directory: PathBuf,
}

impl Worker {
    fn run(self, receiver: crossbeam_channel::Receiver<Command>) {
        while let Ok(command) = receiver.recv() {
            match command {
                Command::Load(key, reply) => {
                    let _ = reply.send(self.load(&key));
                }
                Command::Swap(write, reply) => {
                    let _ = reply.send(self.swap(write));
                }
                Command::Remove(key, expected, reply) => {
                    let _ = reply.send(self.remove(&key, &expected));
                }
                // Commands run in order and each write syncs before it
                // answers, so reaching the flush means all earlier writes
                // have committed.
                Command::Flush(reply) => {
                    let _ = reply.send(Ok(()));
                }
            }
        }
    }

    fn path(&self, key: &str) -> Result<PathBuf, HostError> {
        key_file(key).map(|(file, _)| self.directory.join(file))
    }

    fn load(&self, key: &str) -> Result<Option<StoredValue>, HostError> {
        match fs::read(self.path(key)?) {
            Ok(bytes) => Ok(Some(StoredValue {
                revision: revision(&bytes),
                bytes,
            })),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(host_error(error)),
        }
    }

    fn check(&self, key: &str, expected: Option<&str>) -> Result<PathBuf, HostError> {
        let path = self.path(key)?;
        let actual = self.load(key)?.map(|value| value.revision);
        if actual.as_deref() == expected {
            Ok(path)
        } else {
            Err(HostError::Conflict {
                actual_revision: actual,
            })
        }
    }

    fn swap(&self, write: StorageWrite) -> Result<String, HostError> {
        let path = self.check(&write.key, write.expected_revision.as_deref())?;
        let (_, mode) = key_file(&write.key)?;
        replace_file_atomically(&path, &write.bytes, mode).map_err(host_error)?;
        Ok(revision(&write.bytes))
    }

    fn remove(&self, key: &str, expected: &str) -> Result<(), HostError> {
        let path = self.check(key, Some(expected))?;
        fs::remove_file(path).map_err(host_error)
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use ui_core::host::contract_tests;

    use super::*;

    #[test]
    fn desktop_storage_passes_the_host_contract_for_every_key() {
        let directory = tempfile::tempdir().unwrap();
        let storage = DesktopStorage::open(directory.path().to_path_buf());
        for (key, _, _) in KEYS {
            futures::executor::block_on(contract_tests::storage_compare_and_swap(&storage, key));
        }
    }

    #[test]
    fn keys_map_to_the_existing_profile_files() {
        let directory = tempfile::tempdir().unwrap();
        let storage = DesktopStorage::open(directory.path().to_path_buf());
        for (key, file) in [
            ("workspace-ui/v1", "workspace-ui-v2.json"),
            ("window-state/v1", "window-state-v1.json"),
            ("beta-features/v1", "beta-features.json"),
        ] {
            std::fs::write(directory.path().join(file), file).unwrap();
            let loaded = block_on(storage.load(key.into())).unwrap().unwrap();
            assert_eq!(loaded.bytes, file.as_bytes());
            assert_eq!(loaded.revision, revision(file.as_bytes()));
        }
        assert!(matches!(
            block_on(storage.load("unknown/v1".into())),
            Err(HostError::InvalidInput(_))
        ));
    }

    #[test]
    fn a_file_written_by_another_process_conflicts_with_a_stale_revision() {
        let directory = tempfile::tempdir().unwrap();
        let storage = DesktopStorage::open(directory.path().to_path_buf());
        let key = "beta-features/v1";
        let loaded = block_on(storage.compare_and_swap(StorageWrite {
            key: key.into(),
            expected_revision: None,
            bytes: b"{}".to_vec(),
        }))
        .unwrap();
        std::fs::write(directory.path().join(BETA_FEATURES_FILE), b"{\"x\":1}").unwrap();
        assert_eq!(
            block_on(storage.compare_and_swap(StorageWrite {
                key: key.into(),
                expected_revision: Some(loaded),
                bytes: b"{\"y\":2}".to_vec(),
            })),
            Err(HostError::Conflict {
                actual_revision: Some(revision(b"{\"x\":1}")),
            })
        );
    }

    #[test]
    fn flush_resolves_after_writes_queued_before_it_commit() {
        let directory = tempfile::tempdir().unwrap();
        let storage = DesktopStorage::open(directory.path().to_path_buf());
        let pending = storage.compare_and_swap(StorageWrite {
            key: "window-state/v1".into(),
            expected_revision: None,
            bytes: b"queued".to_vec(),
        });
        block_on(storage.flush()).unwrap();
        assert_eq!(
            std::fs::read(directory.path().join(WINDOW_STATE_FILE)).unwrap(),
            b"queued"
        );
        drop(pending);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_replacement_keeps_the_replaced_file_mode_and_leaves_no_temporary() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("state.json");
        replace_file_atomically(&path, b"one", NewFileMode::Default).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        replace_file_atomically(&path, b"two", NewFileMode::Default).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let entries = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec![std::ffi::OsString::from("state.json")]);
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// The requested mode applies to a file the writer creates; a file that
    /// already exists keeps the mode it has.
    #[cfg(unix)]
    #[test]
    fn a_new_file_gets_the_requested_mode_and_an_existing_file_keeps_its_own() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let private = directory.path().join("private.json");
        replace_file_atomically(&private, b"one", NewFileMode::OwnerOnly).unwrap();
        assert_eq!(mode(&private), 0o600);

        let shared = directory.path().join("shared.json");
        replace_file_atomically(&shared, b"one", NewFileMode::Default).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o644)).unwrap();
        replace_file_atomically(&shared, b"two", NewFileMode::OwnerOnly).unwrap();
        assert_eq!(std::fs::read(&shared).unwrap(), b"two");
        assert_eq!(mode(&shared), 0o644);
    }

    /// Beta switches are created owner-only through the storage key too, as
    /// the file always was.
    #[cfg(unix)]
    #[test]
    fn the_beta_features_key_creates_an_owner_only_file() {
        let directory = tempfile::tempdir().unwrap();
        let storage = DesktopStorage::open(directory.path().to_path_buf());
        block_on(storage.compare_and_swap(StorageWrite {
            key: "beta-features/v1".into(),
            expected_revision: None,
            bytes: b"{}".to_vec(),
        }))
        .unwrap();
        assert_eq!(mode(&directory.path().join(BETA_FEATURES_FILE)), 0o600);
    }
}
