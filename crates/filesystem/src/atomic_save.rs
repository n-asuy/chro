//! Durable replacement of a resolved, regular workspace file. Errors before
//! rename leave the original untouched. A directory-sync error after rename
//! can report failure with the complete replacement already visible.
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::SystemTime,
};

use sha2::{Digest, Sha256};

use crate::FilesystemError;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileState {
    revision: String,
    stamp: FileStamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    readonly: bool,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64, u32),
}

impl FileStamp {
    fn new(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
            readonly: metadata.permissions().readonly(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
                metadata.mode(),
            ),
        }
    }
}

pub(crate) fn revision(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn state(file: &mut File) -> Result<FileState, FilesystemError> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(FilesystemError::NotFile);
    }
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    let stamp = FileStamp::new(&metadata);
    if stamp != FileStamp::new(&file.metadata()?) {
        return Err(FilesystemError::RevisionConflict);
    }
    let digest = digest.finalize();
    Ok(FileState {
        revision: format!("sha256:{digest:x}"),
        stamp,
    })
}

fn open_existing(target: &Path) -> Result<Option<File>, FilesystemError> {
    // Reject symlinks installed since workspace path resolution.
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(FilesystemError::RevisionConflict)
        }
        Ok(metadata) if !metadata.is_file() => return Err(FilesystemError::NotFile),
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    // Opening for writing without truncation retains the permission check of
    // an in-place save, even when the parent directory permits replacement.
    Ok(Some(
        fs::OpenOptions::new().read(true).write(true).open(target)?,
    ))
}

fn path_lock(target: &Path) -> Result<Arc<Mutex<()>>, FilesystemError> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| io::Error::other("save lock poisoned"))?;
    locks.retain(|_, lock| lock.strong_count() > 0);
    let lock = locks
        .get(target)
        .and_then(Weak::upgrade)
        .unwrap_or_default();
    locks.insert(target.to_path_buf(), Arc::downgrade(&lock));
    Ok(lock)
}

#[cfg(unix)]
fn copy_xattrs(original: &File, replacement: &File) -> io::Result<()> {
    use xattr::FileExt;
    if !xattr::SUPPORTED_PLATFORM {
        return Ok(());
    }
    let names: Vec<_> = match original.list_xattr() {
        Ok(names) => names.collect(),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => return Ok(()),
        Err(err) => return Err(err),
    };
    // The temporary file can inherit a default ACL or other attributes from
    // its directory. Keep exactly the source attributes, including absence.
    for inherited in replacement.list_xattr()? {
        if !names.contains(&inherited) {
            replacement.remove_xattr(&inherited)?;
        }
    }
    for name in names {
        let value = original
            .get_xattr(&name)?
            .ok_or_else(|| io::Error::other("file attributes changed during save"))?;
        replacement.set_xattr(&name, &value)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_acl(original: &File, replacement: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // These descriptor-based APIs are declared by the system's sys/acl.h.
    unsafe extern "C" {
        fn acl_init(count: libc::c_int) -> *mut libc::c_void;
        fn acl_set_fd(fd: libc::c_int, acl: *mut libc::c_void) -> libc::c_int;
        fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
    }
    // fcopyfile leaves a destination ACL in place when the source has none.
    // Clear inherited entries first so absence is preserved as well.
    // SAFETY: acl_init allocates an owned empty ACL; the descriptor is open.
    let empty = unsafe { acl_init(0) };
    if empty.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: empty is a valid ACL and stays allocated through acl_set_fd.
    let cleared = unsafe { acl_set_fd(replacement.as_raw_fd(), empty) };
    let error = (cleared != 0).then(io::Error::last_os_error);
    // SAFETY: Free the allocation exactly once, after its last use.
    unsafe { acl_free(empty) };
    if let Some(error) = error {
        return if error.kind() == io::ErrorKind::Unsupported {
            Ok(())
        } else {
            Err(error)
        };
    }
    // SAFETY: Both descriptors remain open for this call. A null copy state
    // requests internal allocation; COPYFILE_ACL copies metadata only.
    let result = unsafe {
        libc::fcopyfile(
            original.as_raw_fd(),
            replacement.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_ACL,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveStage {
    TempCreated,
    BeforeRename,
}

pub(crate) fn save(
    target: &Path,
    data: &[u8],
    expected_revision: Option<&str>,
    validate_path: impl FnOnce() -> Result<(), FilesystemError>,
) -> Result<Metadata, FilesystemError> {
    save_with_hook(
        target,
        data,
        expected_revision,
        validate_path,
        |_, _| Ok(()),
    )
}

fn save_with_hook(
    target: &Path,
    data: &[u8],
    expected_revision: Option<&str>,
    validate_path: impl FnOnce() -> Result<(), FilesystemError>,
    mut hook: impl FnMut(SaveStage, &mut File) -> io::Result<()>,
) -> Result<Metadata, FilesystemError> {
    let lock = path_lock(target)?;
    let _guard = lock
        .lock()
        .map_err(|_| io::Error::other("save lock poisoned"))?;
    let mut original = open_existing(target)?;
    let before = original.as_mut().map(state).transpose()?;
    if let Some(expected) = expected_revision {
        if before.as_ref().map(|state| state.revision.as_str()) != Some(expected) {
            return Err(FilesystemError::RevisionConflict);
        }
    }
    let parent = target
        .parent()
        .ok_or(FilesystemError::InvalidRelativePath)?;
    fs::create_dir_all(parent)?;
    // Open before committing: failure to open the directory must leave the
    // original untouched. Unix directory fsync persists the rename below.
    #[cfg(unix)]
    let directory = File::open(parent)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".chro-save-");
    #[cfg(unix)]
    if original.is_none() {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temporary = builder.tempfile_in(parent)?;
    hook(SaveStage::TempCreated, temporary.as_file_mut())?;
    temporary.write_all(data)?;
    if let Some(original) = original.as_ref() {
        let metadata = original.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{fchown, MetadataExt};
            let staged = temporary.as_file().metadata()?;
            let uid = (staged.uid() != metadata.uid()).then_some(metadata.uid());
            let gid = (staged.gid() != metadata.gid()).then_some(metadata.gid());
            if uid.is_some() || gid.is_some() {
                fchown(temporary.as_file(), uid, gid)?;
            }
            #[cfg(target_os = "macos")]
            copy_acl(original, temporary.as_file())?;
            copy_xattrs(original, temporary.as_file())?;
        }
        temporary
            .as_file()
            .set_permissions(metadata.permissions())?;
    }
    // MoveFileExW must be able to replace the destination. Release our
    // read/write handle once its metadata has been copied. The final hash
    // below uses a fresh handle that also closes before persist.
    #[cfg(windows)]
    drop(original);
    temporary.as_file().sync_all()?;
    let metadata = temporary.as_file().metadata()?;
    hook(SaveStage::BeforeRename, temporary.as_file_mut())?;
    let current = open_existing(target)?.as_mut().map(state).transpose()?;
    if current != before {
        return Err(FilesystemError::RevisionConflict);
    }
    validate_path()?;
    // Hashing an open descriptor alone misses a pathname replaced during the
    // read. Verify that the directory entry still names that same file.
    let path_stamp = match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.is_file() => Some(FileStamp::new(&metadata)),
        Ok(_) => return Err(FilesystemError::RevisionConflict),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    if path_stamp.as_ref() != current.as_ref().map(|state| &state.stamp) {
        return Err(FilesystemError::RevisionConflict);
    }
    // This is optimistic concurrency, not an OS compare-and-swap: unrelated
    // writers cannot be locked across this last check and rename. In-process
    // saves of the same resolved path are serialized by path_lock.
    temporary.persist(target).map_err(|err| err.error)?;
    #[cfg(unix)]
    directory.sync_all()?;
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{self, Write};

    #[cfg(windows)]
    #[test]
    fn guarded_replace_releases_destination_handles_before_commit() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap().join("note.md");
        fs::write(&target, b"agent").unwrap();
        let stale = save(&target, b"user", Some(&revision(b"before")), || Ok(()));
        assert!(matches!(stale, Err(FilesystemError::RevisionConflict)));
        assert_eq!(fs::read(&target).unwrap(), b"agent");
        save(&target, b"merged", Some(&revision(b"agent")), || {
            // Sharing disabled: even one lingering reader or writer fails this.
            File::options().read(true).share_mode(0).open(&target)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"merged");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn rejects_a_directory_entry_replaced_after_hashing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("note.md");
        let other = dir.path().join("other.md");
        fs::write(&target, b"original").unwrap();
        fs::write(&other, b"external").unwrap();
        let result = save(&target, b"editor", None, || {
            fs::rename(&other, &target)?;
            Ok(())
        });
        assert!(matches!(result, Err(FilesystemError::RevisionConflict)));
        assert_eq!(fs::read(&target).unwrap(), b"external");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlink_installed_while_staging() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("note.md");
        let other = dir.path().join("other.md");
        fs::write(&target, b"original").unwrap();
        fs::write(&other, b"external").unwrap();
        let result = save_with_hook(
            &target,
            b"editor",
            None,
            || Ok(()),
            |stage, _| {
                if stage == SaveStage::BeforeRename {
                    fs::remove_file(&target).unwrap();
                    symlink("other.md", &target).unwrap();
                }
                Ok(())
            },
        );
        assert!(matches!(result, Err(FilesystemError::RevisionConflict)));
        assert_eq!(fs::read_link(&target).unwrap(), Path::new("other.md"));
        assert_eq!(fs::read(other).unwrap(), b"external");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn rejects_external_changes_after_the_temporary_file_is_synced() {
        for replacement in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("note.md");
            fs::write(&target, b"original").unwrap();
            let expected = revision(b"original");
            let result = save_with_hook(
                &target,
                b"editor",
                Some(&expected),
                || Ok(()),
                |stage, _| {
                    if stage == SaveStage::BeforeRename {
                        if replacement {
                            let other = dir.path().join("other");
                            fs::write(&other, b"external").unwrap();
                            fs::rename(other, &target).unwrap();
                        } else {
                            fs::write(&target, b"external").unwrap();
                        }
                    }
                    Ok(())
                },
            );
            assert!(matches!(result, Err(FilesystemError::RevisionConflict)));
            assert_eq!(fs::read(&target).unwrap(), b"external");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn failed_saves_never_expose_partial_content_and_remove_temporary_files() {
        for existing in [false, true] {
            for failure_stage in [SaveStage::TempCreated, SaveStage::BeforeRename] {
                let dir = tempfile::tempdir().unwrap();
                let target = dir.path().join("note.md");
                if existing {
                    fs::write(&target, b"original").unwrap();
                }
                let result = save_with_hook(
                    &target,
                    b"complete replacement",
                    None,
                    || Ok(()),
                    |stage, file| {
                        if stage == failure_stage {
                            if stage == SaveStage::TempCreated {
                                file.write_all(b"partial")?;
                            }
                            return Err(io::Error::other("simulated save failure"));
                        }
                        assert_eq!(
                            fs::read(&target).ok(),
                            existing.then(|| b"original".to_vec())
                        );
                        Ok(())
                    },
                );
                assert!(matches!(result, Err(FilesystemError::Io(_))));
                assert_eq!(
                    fs::read(&target).ok(),
                    existing.then(|| b"original".to_vec())
                );
                assert_eq!(
                    fs::read_dir(dir.path()).unwrap().count(),
                    usize::from(existing)
                );
            }
        }
    }

    #[test]
    fn detects_creation_deletion_and_same_content_replacement() {
        for change in ["create", "delete", "replace"] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("note.md");
            if change != "create" {
                fs::write(&target, b"original").unwrap();
            }
            let result = save_with_hook(
                &target,
                b"editor",
                None,
                || Ok(()),
                |stage, _| {
                    if stage == SaveStage::BeforeRename {
                        match change {
                            "create" => fs::write(&target, b"external").unwrap(),
                            "delete" => fs::remove_file(&target).unwrap(),
                            _ => {
                                let other = dir.path().join("other");
                                fs::write(&other, b"original").unwrap();
                                fs::rename(other, &target).unwrap();
                            }
                        }
                    }
                    Ok(())
                },
            );
            assert!(matches!(result, Err(FilesystemError::RevisionConflict)));
        }
    }
}
