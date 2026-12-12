//! FSEvents can coalesce successive writes to an open file without waking a
//! reader. These tests need vnode write notifications for JSONL appends.
use std::{
    fs::File,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Notifications {
    queue: Arc<OwnedFd>,
    events: tokio::sync::mpsc::UnboundedReceiver<io::Result<u32>>,
    worker: Option<std::thread::JoinHandle<()>>,
    root: PathBuf,
    _files: Vec<File>,
}

impl Notifications {
    pub fn new(root: &Path) -> Self {
        // SAFETY: kqueue returns a new descriptor, owned only by this object.
        let descriptor = unsafe { libc::kqueue() };
        assert!(descriptor >= 0, "kqueue: {}", io::Error::last_os_error());
        // SAFETY: the successful descriptor is transferred exactly once.
        let queue = Arc::new(unsafe { OwnedFd::from_raw_fd(descriptor) });
        // SAFETY: the live descriptor supports F_SETFD. Never leak it to a server child.
        assert_eq!(
            unsafe { libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
        let stop = libc::kevent {
            ident: 0,
            filter: libc::EVFILT_USER,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: register the wake used to stop and join the listener.
        assert_eq!(
            unsafe {
                libc::kevent(
                    descriptor,
                    &stop,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                )
            },
            0
        );
        let (send, events) = tokio::sync::mpsc::unbounded_channel();
        let listener = queue.clone();
        // A kqueue descriptor cannot itself be registered with Tokio's kqueue
        // reactor on macOS. One blocking listener forwards native events instead.
        let worker = std::thread::spawn(move || loop {
            // SAFETY: the queue stays open and kevent initializes one event.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            let count = unsafe {
                libc::kevent(
                    listener.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    &mut event,
                    1,
                    std::ptr::null(),
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                let _ = send.send(Err(error));
                return;
            }
            if event.filter == libc::EVFILT_USER {
                return;
            }
            if send.send(Ok(event.fflags)).is_err() {
                return;
            }
        });
        let mut notifications = Self {
            queue,
            events,
            worker: Some(worker),
            root: root.canonicalize().unwrap(),
            _files: Vec::new(),
        };
        notifications.refresh();
        notifications
    }

    /// Register before reading state. Reopen paths on every wake so atomic
    /// replacements and newly created directories are watched too. Keep the
    /// old descriptors until registration finishes to leave no observation gap.
    pub fn refresh(&mut self) {
        fn watch(queue: i32, path: &Path, files: &mut Vec<File>) -> io::Result<()> {
            let file = match File::open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            };
            let change = libc::kevent {
                ident: file.as_raw_fd() as _,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: libc::NOTE_WRITE
                    | libc::NOTE_EXTEND
                    | libc::NOTE_RENAME
                    | libc::NOTE_DELETE,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            // SAFETY: the change is initialized and its descriptor stays open.
            if unsafe { libc::kevent(queue, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) }
                < 0
            {
                return Err(io::Error::last_os_error());
            }
            let is_dir = file.metadata()?.is_dir();
            files.push(file);
            if is_dir {
                for entry in std::fs::read_dir(path)? {
                    let entry = entry?;
                    // Do not follow workspace symlinks outside the fixture.
                    if !entry.file_type()?.is_symlink() {
                        watch(queue, &entry.path(), files)?;
                    }
                }
            }
            Ok(())
        }
        let mut files = Vec::new();
        watch(self.queue.as_raw_fd(), &self.root, &mut files).unwrap();
        self._files = files;
    }

    pub async fn next(&mut self) -> u32 {
        self.events
            .recv()
            .await
            .expect("vnode listener closed")
            .unwrap()
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        let stop = libc::kevent {
            ident: 0,
            filter: libc::EVFILT_USER,
            flags: 0,
            fflags: libc::NOTE_TRIGGER,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: wake the live listener before closing any of its descriptors.
        assert_eq!(
            unsafe {
                libc::kevent(
                    self.queue.as_raw_fd(),
                    &stop,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                )
            },
            0
        );
        self.worker.take().unwrap().join().unwrap();
    }
}
