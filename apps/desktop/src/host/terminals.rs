//! Desktop terminals: native PTYs behind the portable `Terminals` contract.
//!
//! Spawning (login-shell environment capture included) runs on a worker
//! thread under the process-wide spawn supervisor, which caps concurrent
//! spawns. Output reaches the caller through the PTY's awaitable event queue,
//! so nothing polls. Writes wait for room in the PTY's bounded input queue
//! (backpressure); resize and close act at call time, so calls issued in
//! order reach the PTY in that order whether or not their futures are polled.
//!
//! A handle stays live until it is closed or its exit event has been
//! delivered through its stream; after that every call naming it is stale.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::ready;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::Duration;

use futures::channel::oneshot;
use terminal_core::{
    CommandSpec, EventQueue, Pty, ShellEnvSource, TerminalId, TerminalOutput,
    TerminalSpawnSupervisor, TerminalSpec,
};
use ui_core::host::{Handle, HostError, HostFuture, HostStream, PtyEvent, PtySpec, Terminals};

/// Shared by every adapter in the process, so the spawn cap is global.
static SPAWN_SUPERVISOR: OnceLock<TerminalSpawnSupervisor> = OnceLock::new();

pub(crate) struct DesktopTerminals {
    /// Read at each spawn, so a settings change applies to the next terminal.
    env_capture_timeout: Box<dyn Fn() -> Duration>,
    table: Rc<RefCell<TerminalTable>>,
}

#[derive(Default)]
struct TerminalTable {
    last_handle: u64,
    live: HashMap<u64, Pty>,
}

impl TerminalTable {
    fn insert(&mut self, pty: Pty) -> Handle {
        self.last_handle += 1;
        self.live.insert(self.last_handle, pty);
        Handle(self.last_handle)
    }
}

impl DesktopTerminals {
    /// `env_capture_timeout` bounds the login-shell startup files that run
    /// to capture the environment for a spec with `login_shell` set.
    pub(crate) fn new(env_capture_timeout: impl Fn() -> Duration + 'static) -> Self {
        Self {
            env_capture_timeout: Box::new(env_capture_timeout),
            table: Rc::default(),
        }
    }

    fn with_live<T>(
        &self,
        id: Handle,
        action: impl FnOnce(&mut Pty) -> Result<T, HostError>,
    ) -> Result<T, HostError> {
        let mut table = self.table.borrow_mut();
        let pty = table
            .live
            .get_mut(&id.0)
            .ok_or(HostError::StaleHandle(id))?;
        action(pty)
    }
}

/// How the portable spec maps onto a native spawn: no executable means the
/// user's login shell (`-l`), and `login_shell` asks for the environment the
/// login shell's startup files establish instead of the desktop process's.
fn terminal_spec(spec: PtySpec, env_capture_timeout: Duration) -> Result<TerminalSpec, HostError> {
    let command = match spec.executable {
        Some(program) => CommandSpec::Command {
            program,
            args: spec.args,
        },
        None if spec.args.is_empty() => CommandSpec::LoginShell,
        None => {
            return Err(HostError::InvalidInput(
                "terminal arguments need an executable".into(),
            ))
        }
    };
    Ok(TerminalSpec {
        id: TerminalId::new(),
        command,
        working_directory: working_directory(&spec.cwd),
        env_source: if spec.login_shell {
            ShellEnvSource::LoginShell
        } else {
            ShellEnvSource::ProcessFallback
        },
        env_capture_timeout,
        environment: spec.environment,
        columns: spec.columns,
        rows: spec.rows,
    })
}

/// Where a terminal for `cwd` starts: that folder when it exists (the
/// filesystem root stands for no project), else the user's home, else the
/// process's own folder.
fn working_directory(cwd: &str) -> PathBuf {
    let requested = PathBuf::from(cwd);
    if !cwd.is_empty() && requested != Path::new("/") && requested.is_dir() {
        return requested;
    }
    directories::UserDirs::new()
        .map(|directories| directories.home_dir().to_owned())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The PTY's events until its queue ends. Delivering the exit retires the
/// handle, so calls made after the caller has seen the exit are stale.
fn events(
    queue: EventQueue,
    table: Weak<RefCell<TerminalTable>>,
    id: Handle,
) -> HostStream<PtyEvent> {
    Box::pin(futures::stream::unfold(
        (queue, table),
        move |(queue, table)| async move {
            let event = match queue.recv().await? {
                TerminalOutput::Bytes(bytes) => PtyEvent::Output(bytes),
                TerminalOutput::Exited { code } => {
                    if let Some(table) = table.upgrade() {
                        table.borrow_mut().live.remove(&id.0);
                    }
                    PtyEvent::Exit(code)
                }
            };
            Some((Ok(event), (queue, table)))
        },
    ))
}

impl Terminals for DesktopTerminals {
    fn spawn_pty(&self, spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
        let spec = match terminal_spec(spec, (self.env_capture_timeout)()) {
            Ok(spec) => spec,
            Err(error) => return Box::pin(ready(Err(error))),
        };
        let (sender, receiver) = oneshot::channel();
        let worker = std::thread::Builder::new()
            .name("chro-terminal-spawn".into())
            .spawn(move || {
                let supervisor = SPAWN_SUPERVISOR
                    .get_or_init(|| TerminalSpawnSupervisor::new(Default::default()));
                // A dropped spawn future drops the receiver; the PTY then
                // drops here, which terminates the child.
                let _ = sender.send(supervisor.spawn(&spec));
            });
        if let Err(error) = worker {
            return Box::pin(ready(Err(HostError::Io(error.to_string()))));
        }
        let table = self.table.clone();
        Box::pin(async move {
            let (pty, queue) = receiver
                .await
                .map_err(|_| HostError::Io("terminal spawn worker stopped".into()))?
                .map_err(|error| HostError::Io(error.to_string()))?;
            let id = table.borrow_mut().insert(pty);
            Ok((id, events(queue, Rc::downgrade(&table), id)))
        })
    }

    fn write_pty(&self, id: Handle, bytes: Vec<u8>) -> HostFuture<()> {
        match self.with_live(id, |pty| Ok(pty.write(bytes))) {
            Ok(write) => Box::pin(async move {
                write
                    .await
                    .map_err(|error| HostError::Io(error.to_string()))
            }),
            Err(error) => Box::pin(ready(Err(error))),
        }
    }

    fn resize_pty(&self, id: Handle, columns: u16, rows: u16) -> HostFuture<()> {
        Box::pin(ready(self.with_live(id, |pty| {
            pty.resize(columns, rows)
                .map_err(|error| HostError::Io(error.to_string()))
        })))
    }

    /// Retires the handle and terminates the child and its descendants off
    /// this thread; the stream still reports the exit, then ends.
    fn close_pty(&self, id: Handle) -> HostFuture<()> {
        let closed = self.table.borrow_mut().live.remove(&id.0);
        Box::pin(ready(match closed {
            Some(pty) => {
                drop(pty);
                Ok(())
            }
            None => Err(HostError::StaleHandle(id)),
        }))
    }
}

// All transcript filesystem operations share one worker. Pending checkpoints
// coalesce per path, so a slow disk retains at most one transcript per tab.
// Discards replace queued checkpoints and follow any write already in flight.
struct PendingTranscript {
    transcript: Option<terminal_core::TerminalTranscript>,
    replies: Vec<oneshot::Sender<std::io::Result<()>>>,
}

enum TranscriptRequest {
    Load(
        PathBuf,
        oneshot::Sender<std::io::Result<terminal_core::TerminalTranscript>>,
    ),
    Apply(PathBuf),
    Flush(oneshot::Sender<()>),
}

pub(crate) struct TranscriptWorker {
    requests: std::sync::mpsc::Sender<TranscriptRequest>,
    pending: std::sync::Arc<std::sync::Mutex<HashMap<PathBuf, PendingTranscript>>>,
}

impl TranscriptWorker {
    pub(crate) fn install(cx: &mut gpui::App) {
        match Self::new() {
            Ok(worker) => {
                let worker = std::sync::Arc::new(worker);
                let on_quit = worker.clone();
                // Views already dropped by the last window's close have no
                // quit callback left. Drain their queued checkpoints as well.
                cx.on_app_quit(move |_| {
                    let worker = on_quit.clone();
                    async move {
                        let _ = worker.flush().await;
                    }
                })
                .detach();
                cx.set_global(terminal_view::TranscriptPersistence(worker));
            }
            Err(error) => tracing::error!(%error, "terminal persistence worker could not start"),
        }
    }

    fn new() -> std::io::Result<Self> {
        let (requests, incoming) = std::sync::mpsc::channel();
        let pending = std::sync::Arc::new(std::sync::Mutex::new(HashMap::<
            PathBuf,
            PendingTranscript,
        >::new()));
        let updates = pending.clone();
        std::thread::Builder::new().name("chro-terminal-snapshots".into()).spawn(move || {
            while let Ok(request) = incoming.recv() {
                match request {
                    TranscriptRequest::Load(path, reply) => {
                        let result = terminal_core::TerminalTranscript::load(&path, terminal_core::DEFAULT_MAX_TRANSCRIPT_BYTES);
                        if let Err(error) = &result {
                            if error.kind() != std::io::ErrorKind::NotFound {
                                tracing::warn!(?path, %error, "terminal snapshot could not be restored");
                            }
                        }
                        let _ = reply.send(result);
                    }
                    TranscriptRequest::Apply(path) => {
                        let update = updates.lock().unwrap().remove(&path);
                        let Some(update) = update else { continue; };
                        let result = match update.transcript {
                            Some(transcript) => transcript.save_atomic(&path),
                            None => match std::fs::remove_file(&path) {
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                                result => result,
                            },
                        };
                        if let Err(error) = &result {
                            tracing::warn!(?path, %error, "terminal snapshot persistence failed");
                        }
                        for reply in update.replies {
                            let result = result.as_ref().map(|_| ()).map_err(|error| std::io::Error::new(error.kind(), error.to_string()));
                            let _ = reply.send(result);
                        }
                    }
                    TranscriptRequest::Flush(reply) => {
                        let _ = reply.send(());
                    }
                }
            }
        })?;
        Ok(Self { requests, pending })
    }

    fn flush(&self) -> terminal_core::transcript::TranscriptFuture<()> {
        let (reply, result) = oneshot::channel();
        let _ = self.requests.send(TranscriptRequest::Flush(reply));
        Box::pin(async move {
            result
                .await
                .map_err(|_| std::io::Error::other("terminal snapshot worker stopped"))
        })
    }

    fn enqueue(
        &self,
        path: PathBuf,
        transcript: Option<terminal_core::TerminalTranscript>,
    ) -> terminal_core::transcript::TranscriptFuture<()> {
        let (reply, result) = oneshot::channel();
        let mut pending = self.pending.lock().unwrap();
        let mut update = PendingTranscript {
            transcript,
            replies: vec![reply],
        };
        let needs_wake = if let Some(previous) = pending.remove(&path) {
            update.replies.extend(
                previous
                    .replies
                    .into_iter()
                    .filter(|reply| !reply.is_canceled()),
            );
            false
        } else {
            true
        };
        pending.insert(path.clone(), update);
        if needs_wake
            && self
                .requests
                .send(TranscriptRequest::Apply(path.clone()))
                .is_err()
        {
            pending.remove(&path);
        }
        Box::pin(async move {
            result
                .await
                .map_err(|_| std::io::Error::other("terminal snapshot worker stopped"))?
        })
    }
}

impl terminal_core::transcript::TranscriptStore for TranscriptWorker {
    fn load(
        &self,
        path: PathBuf,
    ) -> terminal_core::transcript::TranscriptFuture<terminal_core::TerminalTranscript> {
        let (reply, result) = oneshot::channel();
        let _ = self.requests.send(TranscriptRequest::Load(path, reply));
        Box::pin(async move {
            result
                .await
                .map_err(|_| std::io::Error::other("terminal snapshot worker stopped"))?
        })
    }
    fn checkpoint(
        &self,
        path: PathBuf,
        transcript: terminal_core::TerminalTranscript,
    ) -> terminal_core::transcript::TranscriptFuture<()> {
        self.enqueue(path, Some(transcript))
    }
    fn discard(&self, path: PathBuf) -> terminal_core::transcript::TranscriptFuture<()> {
        self.enqueue(path, None)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use futures::executor::block_on;
    use futures::future::{select, Either};
    use futures::StreamExt;
    use ui_core::host::{contract_tests, Capability};

    use super::*;

    #[test]
    fn snapshot_worker_orders_checkpoints_and_discard_even_when_futures_are_dropped() {
        use terminal_core::{
            transcript::TranscriptStore, TerminalTranscript, DEFAULT_MAX_TRANSCRIPT_BYTES,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal.term");
        let worker = TranscriptWorker::new().unwrap();
        let mut transcript = TerminalTranscript::new(100, 30, DEFAULT_MAX_TRANSCRIPT_BYTES);
        transcript.record(b"first");
        drop(worker.checkpoint(path.clone(), transcript.clone()));
        transcript.record(b" second");
        block_on(worker.checkpoint(path.clone(), transcript.clone())).unwrap();
        assert_eq!(block_on(worker.load(path.clone())).unwrap(), transcript);
        drop(worker.checkpoint(path.clone(), transcript));
        block_on(worker.discard(path.clone())).unwrap();
        assert!(
            !path.exists(),
            "a queued checkpoint cannot resurrect a closed tab"
        );
        assert_eq!(
            block_on(worker.load(path)).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );

        let path = dir.path().join("closed-window.term");
        let mut final_snapshot = TerminalTranscript::new(80, 24, DEFAULT_MAX_TRANSCRIPT_BYTES);
        final_snapshot.record(b"last window output");
        drop(worker.checkpoint(path.clone(), final_snapshot.clone()));
        block_on(worker.flush()).unwrap();
        assert_eq!(
            TerminalTranscript::load(&path, DEFAULT_MAX_TRANSCRIPT_BYTES).unwrap(),
            final_snapshot
        );
    }

    /// A child that runs no startup files and inherits only this test
    /// process's environment.
    fn spec(script: &str) -> PtySpec {
        PtySpec {
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            executable: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            environment: Vec::new(),
            columns: 80,
            rows: 24,
            login_shell: false,
        }
    }

    fn terminals() -> DesktopTerminals {
        DesktopTerminals::new(|| Duration::from_secs(1))
    }

    /// Every event until the stream ends; fails instead of hanging.
    fn collect(mut events: HostStream<PtyEvent>) -> (String, Option<Option<i32>>) {
        let (timeout_tx, mut timeout) = oneshot::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let _ = timeout_tx.send(());
        });
        let mut output = Vec::new();
        let mut exit = None;
        loop {
            match block_on(select(events.next(), &mut timeout)) {
                Either::Left((Some(Ok(PtyEvent::Output(bytes))), _)) => {
                    assert!(exit.is_none(), "no output after exit");
                    output.extend(bytes);
                }
                Either::Left((Some(Ok(PtyEvent::Exit(code))), _)) => exit = Some(code),
                Either::Left((Some(Err(error)), _)) => panic!("terminal stream failed: {error}"),
                Either::Left((None, _)) => break,
                Either::Right(_) => panic!(
                    "terminal stream did not end; output so far {:?}",
                    String::from_utf8_lossy(&output)
                ),
            }
        }
        (String::from_utf8_lossy(&output).into_owned(), exit)
    }

    #[test]
    fn desktop_terminals_pass_the_host_contract() {
        let terminals = terminals();
        futures::executor::block_on(contract_tests::terminals_reject_stale_handles(
            &terminals,
            spec("cat"),
        ));
        futures::executor::block_on(contract_tests::terminals_respect_capabilities(
            &terminals,
            &[Capability::Pty],
            spec("cat"),
        ));
    }

    #[test]
    fn the_child_gets_the_spec_size_environment_and_input_and_its_exit_retires_the_handle() {
        let terminals = terminals();
        let (id, events) = block_on(terminals.spawn_pty(PtySpec {
            environment: vec![("CHRO_TERMINAL_EXTRA".into(), "x".into())],
            columns: 90,
            rows: 20,
            ..spec("stty size; IFS= read -r line; printf 'got:%s:%s\\n' \"$line\" \"$CHRO_TERMINAL_EXTRA\"")
        }))
        .expect("spawn");
        block_on(terminals.write_pty(id, b"hi\r".to_vec())).expect("write");

        let (output, exit) = collect(events);
        assert!(output.contains("20 90"), "initial size: {output:?}");
        assert!(
            output.contains("got:hi:x"),
            "input and environment: {output:?}"
        );
        assert_eq!(exit, Some(Some(0)));
        assert_eq!(
            block_on(terminals.write_pty(id, b"late".to_vec())),
            Err(HostError::StaleHandle(id)),
            "a delivered exit retires the handle"
        );
        assert_eq!(
            block_on(terminals.close_pty(id)),
            Err(HostError::StaleHandle(id))
        );
    }

    #[test]
    fn resize_reaches_the_pty_before_later_input() {
        let terminals = terminals();
        let (id, events) =
            block_on(terminals.spawn_pty(spec("IFS= read -r line; stty size"))).expect("spawn");
        // Neither future is polled before the next call: resize acts at call
        // time, so the child reads the line only after the size changed.
        let resize = terminals.resize_pty(id, 100, 31);
        let write = terminals.write_pty(id, b"\r".to_vec());
        assert_eq!(block_on(write), Ok(()));
        assert_eq!(block_on(resize), Ok(()));
        let (output, exit) = collect(events);
        assert!(output.contains("31 100"), "size after resize: {output:?}");
        assert_eq!(exit, Some(Some(0)));
    }

    #[test]
    fn close_acts_when_called_even_if_its_future_is_dropped() {
        let terminals = terminals();
        let (id, _events) = block_on(terminals.spawn_pty(spec("cat"))).expect("spawn");
        drop(terminals.close_pty(id));
        assert_eq!(
            block_on(terminals.write_pty(id, b"late".to_vec())),
            Err(HostError::StaleHandle(id)),
            "the handle is stale from the close call on"
        );
        assert_eq!(
            block_on(terminals.close_pty(id)),
            Err(HostError::StaleHandle(id))
        );
    }

    #[test]
    fn arguments_without_an_executable_are_rejected_before_spawning() {
        let result = block_on(terminals().spawn_pty(PtySpec {
            executable: None,
            ..spec("cat")
        }));
        assert!(
            matches!(result, Err(HostError::InvalidInput(_))),
            "{:?}",
            result.map(|(id, _)| id)
        );
    }

    #[test]
    fn a_missing_or_unset_folder_starts_the_terminal_in_the_default_folder() {
        let folder = tempfile::tempdir().unwrap();
        let existing = folder.path().to_string_lossy().into_owned();
        assert_eq!(working_directory(&existing), folder.path());
        let default = working_directory("");
        assert!(default.is_dir());
        assert_eq!(working_directory("/"), default);
        assert_eq!(working_directory("/no/such/folder/for/chro"), default);
    }

    #[test]
    fn a_login_shell_spec_without_an_executable_maps_to_the_login_shell_with_captured_environment()
    {
        let spec = terminal_spec(
            PtySpec {
                executable: None,
                args: Vec::new(),
                login_shell: true,
                ..spec("")
            },
            Duration::from_millis(1500),
        )
        .expect("valid spec");
        assert!(matches!(spec.command, CommandSpec::LoginShell));
        assert_eq!(spec.env_source, ShellEnvSource::LoginShell);
        assert_eq!(spec.env_capture_timeout, Duration::from_millis(1500));
        assert_eq!((spec.columns, spec.rows), (80, 24));
    }
}
