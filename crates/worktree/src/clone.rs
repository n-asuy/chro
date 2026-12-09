//! Copy-on-write file clones and the storage a file does not share.
//!
//! On APFS a clone shares every block with its original until one of them is
//! written, so cloning a checkout's files costs almost no space. The same
//! sharing makes allocated blocks overstate what a directory of clones holds:
//! each clone reports the full size. `shared_file_private_size` asks the
//! filesystem, for a file that shares blocks, the part that is the file's
//! alone, which is what removing it frees.
//!
//! On Linux, filesystems with reflinks (btrfs, XFS) clone the same way
//! through `FICLONE`; there is no portable query for unshared storage, so
//! `shared_file_private_size` reports nothing and callers count blocks. Other
//! platforms have no clone here: `clone_file` reports `Unsupported`.

use std::{io, path::Path};

/// Why a clone did not happen.
#[derive(Debug)]
pub enum CloneError {
    /// The filesystem or platform cannot clone between these paths at all
    /// (another volume, a filesystem without clones). No later clone between
    /// the same two trees will succeed either.
    Unsupported,
    /// This one file could not be cloned (missing source, existing target).
    /// Only platforms with a clone primitive get as far as one file.
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    Failed(io::Error),
}

#[cfg(target_os = "macos")]
mod apfs {
    use super::CloneError;
    use std::{
        ffi::{c_char, c_int, c_uint, c_void, CString},
        io,
        mem::size_of,
        os::unix::ffi::OsStrExt,
        path::Path,
    };

    const CLONE_NOFOLLOW: u32 = 0x0001;
    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
    const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;
    const ATTR_CMNEXT_EXT_FLAGS: u32 = 0x0000_0200;
    const EF_MAY_SHARE_BLOCKS: u64 = 0x0000_0001;
    const FSOPT_NOFOLLOW: c_uint = 0x0000_0001;
    const FSOPT_ATTR_CMN_EXTENDED: c_uint = 0x0000_0020;
    const EXDEV: i32 = 18;
    const ENOTSUP: i32 = 45;

    #[repr(C)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    /// The reply layout when asking for the returned set, the private size and
    /// the extended flags: total length, the returned attribute set, then the
    /// attributes in bit order.
    #[repr(C, packed(4))]
    struct SharingReply {
        length: u32,
        returned: [u32; 5],
        private_size: i64,
        ext_flags: u64,
    }

    extern "C" {
        fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
        fn getattrlist(
            path: *const c_char,
            attr_list: *mut c_void,
            attr_buf: *mut c_void,
            attr_buf_size: usize,
            options: c_uint,
        ) -> c_int;
    }

    fn c_path(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
    }

    pub fn clone_file(source: &Path, target: &Path) -> Result<(), CloneError> {
        let source = c_path(source).map_err(CloneError::Failed)?;
        let target = c_path(target).map_err(CloneError::Failed)?;
        // SAFETY: both pointers are valid NUL-terminated strings for the call.
        if unsafe { clonefile(source.as_ptr(), target.as_ptr(), CLONE_NOFOLLOW) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(EXDEV) | Some(ENOTSUP) => Err(CloneError::Unsupported),
            _ => Err(CloneError::Failed(error)),
        }
    }

    pub fn shared_file_private_size(path: &Path) -> Option<u64> {
        let path = c_path(path).ok()?;
        let mut request = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS,
            volattr: 0,
            dirattr: 0,
            fileattr: 0,
            forkattr: ATTR_CMNEXT_PRIVATESIZE | ATTR_CMNEXT_EXT_FLAGS,
        };
        let mut reply = SharingReply {
            length: 0,
            returned: [0; 5],
            private_size: 0,
            ext_flags: 0,
        };
        // SAFETY: `request` and `reply` are live, correctly laid out buffers
        // and the size passed is the reply buffer's own size.
        let status = unsafe {
            getattrlist(
                path.as_ptr(),
                (&mut request as *mut AttrList).cast(),
                (&mut reply as *mut SharingReply).cast(),
                size_of::<SharingReply>(),
                FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED,
            )
        };
        // The fifth word of the returned set is the extended common group.
        let returned = reply.returned[4];
        let wanted = ATTR_CMNEXT_PRIVATESIZE | ATTR_CMNEXT_EXT_FLAGS;
        if status != 0 || returned & wanted != wanted {
            return None;
        }
        // A file that shares nothing is counted by its blocks: right after a
        // write its private size can read zero until the data is allocated.
        if reply.ext_flags & EF_MAY_SHARE_BLOCKS == 0 {
            return None;
        }
        u64::try_from(reply.private_size).ok()
    }
}

#[cfg(target_os = "linux")]
mod reflink {
    use super::CloneError;
    use std::{
        fs, io,
        os::unix::{fs::symlink, io::AsRawFd},
        path::Path,
    };

    pub fn clone_file(source: &Path, target: &Path) -> Result<(), CloneError> {
        let metadata = fs::symlink_metadata(source).map_err(CloneError::Failed)?;
        if metadata.file_type().is_symlink() {
            let link = fs::read_link(source).map_err(CloneError::Failed)?;
            return symlink(link, target).map_err(CloneError::Failed);
        }
        let input = fs::File::open(source).map_err(CloneError::Failed)?;
        let output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map_err(CloneError::Failed)?;
        // SAFETY: both descriptors stay open for the duration of the call.
        let cloned = unsafe { libc::ioctl(output.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) };
        let result = if cloned == 0 {
            // Like clonefile, the clone keeps the original's mode.
            output
                .set_permissions(metadata.permissions())
                .map_err(CloneError::Failed)
        } else {
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                // Another filesystem, or one without reflinks.
                Some(libc::EXDEV | libc::EOPNOTSUPP | libc::EINVAL | libc::ENOTTY) => {
                    Err(CloneError::Unsupported)
                }
                _ => Err(CloneError::Failed(error)),
            }
        };
        if result.is_err() {
            drop(output);
            let _ = fs::remove_file(target);
        }
        result
    }
}

/// Clone `source` to the new file `target`, sharing its storage. A symlink is
/// cloned as the link, never followed.
pub fn clone_file(source: &Path, target: &Path) -> Result<(), CloneError> {
    #[cfg(target_os = "macos")]
    {
        apfs::clone_file(source, target)
    }
    #[cfg(target_os = "linux")]
    {
        reflink::clone_file(source, target)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (source, target);
        Err(CloneError::Unsupported)
    }
}

/// For a regular file (not followed if a link) that shares blocks with a
/// clone, the bytes no clone shares. `None` when it shares nothing or the
/// filesystem cannot say; its allocated blocks are then what it holds.
pub fn shared_file_private_size(path: &Path) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        apfs::shared_file_private_size(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    /// Whether the temporary directory's filesystem clones or not, a clone
    /// either is a faithful copy or leaves nothing behind.
    #[test]
    fn a_clone_is_a_faithful_copy_or_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("tool.sh");
        fs::write(&source, b"#!/bin/sh\necho cloned\n").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();
        let target = tmp.path().join("clone.sh");

        match clone_file(&source, &target) {
            Ok(()) => {
                assert_eq!(fs::read(&target).unwrap(), fs::read(&source).unwrap());
                let mode = fs::metadata(&target).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o755);
            }
            Err(CloneError::Unsupported) => assert!(!target.exists()),
            Err(CloneError::Failed(error)) => panic!("clone failed: {error}"),
        }
    }

    #[test]
    fn an_existing_target_is_a_failed_clone_and_is_left_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let target = tmp.path().join("target");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"old").unwrap();

        let result = clone_file(&source, &target);

        if cfg!(any(target_os = "macos", target_os = "linux")) {
            assert!(matches!(result, Err(CloneError::Failed(_))));
        }
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_symlink_is_cloned_as_the_link() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink("missing-target", &link).unwrap();
        let target = tmp.path().join("clone");

        clone_file(&link, &target).unwrap();

        assert_eq!(fs::read_link(&target).unwrap(), Path::new("missing-target"));
    }
}
