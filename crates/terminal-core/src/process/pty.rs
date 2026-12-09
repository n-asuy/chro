//! The child-process layer behind a terminal.
//!
//! This spawns a child inside a real platform PTY and streams its output over
//! the [`EventQueue`]. Keeping the PTY master alive here gives the view one
//! place to resize, write to, and terminate the session.

use std::future::Future;
use std::io::{Read, Write};
use std::thread;

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use sysinfo::{Pid, Signal, System};

use super::event_queue::{EventQueue, EventSender};
use super::pty_info::PtyInfo;
use super::shell_env::{capture_login_shell_environment, login_shell_program};
use crate::{CommandSpec, ShellEnvSource, TerminalOutput, TerminalSpec};

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("failed to spawn terminal process: {0}")]
    Spawn(#[source] anyhow::Error),
}

/// Input chunks waiting for the writer thread. A full queue makes
/// [`Pty::write`] wait, which backpressures whoever types or pastes.
const MAX_PENDING_INPUT_CHUNKS: usize = 128;

/// The host-owned terminal identity, applied after the caller's extra
/// environment so a caller cannot misdescribe the emulator to the child.
const IDENTITY_ENVIRONMENT: [(&str, &str); 5] = [
    ("CHRO_TERM", "true"),
    ("TERM_PROGRAM", "chro"),
    ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
    ("TERM", "xterm-256color"),
    ("COLORTERM", "truecolor"),
];

/// A running terminal process. Holds the input pipe and process metadata; the
/// reader/wait threads own the rest and feed the [`EventQueue`].
pub struct Pty {
    info: PtyInfo,
    master: Box<dyn MasterPty + Send>,
    writer: async_channel::Sender<Vec<u8>>,
    killer: Option<Box<dyn ChildKiller + Send + Sync>>,
}

impl Pty {
    /// Spawn the process described by `spec`, returning the handle and the
    /// output queue the view should drain.
    pub fn spawn(spec: &TerminalSpec) -> Result<(Pty, EventQueue), PtyError> {
        let login_shell = login_shell_program();
        let (program, args) = match &spec.command {
            CommandSpec::LoginShell => (login_shell.clone(), vec!["-l".into()]),
            CommandSpec::Command { program, args } => (program.into(), args.clone()),
        };

        let mut info = PtyInfo::new(spec.working_directory.clone(), spec.columns, spec.rows);
        let pair = native_pty_system()
            .openpty(info.size())
            .map_err(PtyError::Spawn)?;

        let mut command = CommandBuilder::new(&program);
        command.args(&args);
        command.cwd(&spec.working_directory);
        if spec.env_source == ShellEnvSource::LoginShell {
            match capture_login_shell_environment(
                &login_shell,
                &spec.working_directory,
                spec.env_capture_timeout,
            ) {
                Ok(environment) => {
                    command.env_clear();
                    for (key, value) in environment {
                        command.env(key, value);
                    }
                }
                Err(error) => tracing::warn!(
                    shell = ?login_shell,
                    cwd = ?spec.working_directory,
                    %error,
                    "login shell environment capture failed; using process environment"
                ),
            }
        }
        for (key, value) in &spec.environment {
            command.env(key, value);
        }
        if command.get_env("LANG").is_none() {
            command.env("LANG", "en_US.UTF-8");
        }
        for (key, value) in IDENTITY_ENVIRONMENT {
            command.env(key, value);
        }
        let mut child = pair.slave.spawn_command(command).map_err(PtyError::Spawn)?;

        info.pid = child.process_id();

        let (tx, queue) = EventQueue::new();
        let reader = pair.master.try_clone_reader().map_err(PtyError::Spawn)?;
        let writer = pair.master.take_writer().map_err(PtyError::Spawn)?;
        let writer = spawn_writer(writer);
        let killer = child.clone_killer();
        let reader_thread = spawn_reader(reader, tx.clone());
        drop(pair.slave);

        // Wait thread owns the child. Waiting for the reader before publishing
        // Exited guarantees that the view has received every final PTY byte.
        thread::Builder::new()
            .name("chro-pty-wait".into())
            .spawn(move || {
                let code = child.wait().ok().map(|status| status.exit_code() as i32);
                let _ = reader_thread.join();
                let _ = tx.send_blocking(TerminalOutput::Exited { code });
            })
            .expect("spawn pty wait thread");

        Ok((
            Pty {
                info,
                master: pair.master,
                writer,
                killer: Some(killer),
            },
            queue,
        ))
    }

    pub fn info(&self) -> &PtyInfo {
        &self.info
    }

    /// Queue `data` for the process's stdin. The future resolves once the
    /// writer thread has room for it, so awaiting each write in turn keeps
    /// input ordered and bounded. It holds no borrow of the PTY; dropping it
    /// before it resolves discards `data`.
    pub fn write(&self, data: Vec<u8>) -> impl Future<Output = std::io::Result<()>> + 'static {
        let writer = self.writer.clone();
        async move {
            writer.send(data).await.map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "terminal input worker stopped",
                )
            })
        }
    }

    /// Resize both the kernel PTY and the metadata presented to the UI.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), PtyError> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(PtyError::Spawn)?;
        self.info.cols = cols;
        self.info.rows = rows;
        Ok(())
    }

    /// Ask the child process to terminate. The wait thread will still emit the
    /// authoritative exit event.
    pub fn terminate(&mut self) -> std::io::Result<()> {
        signal_descendants(self.info.pid, Signal::Hangup);
        self.killer
            .as_mut()
            .expect("PTY killer is available before drop")
            .kill()
    }
}

fn spawn_writer(mut writer: Box<dyn Write + Send>) -> async_channel::Sender<Vec<u8>> {
    let (sender, receiver) = async_channel::bounded::<Vec<u8>>(MAX_PENDING_INPUT_CHUNKS);
    thread::Builder::new()
        .name("chro-pty-write".into())
        .spawn(move || {
            while let Ok(bytes) = receiver.recv_blocking() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        })
        .expect("spawn pty writer thread");
    sender
}

impl Drop for Pty {
    fn drop(&mut self) {
        let pid = self.info.pid;
        let Some(mut killer) = self.killer.take() else {
            return;
        };
        // Discover descendants before terminating the shell: background jobs
        // are reparented as soon as their shell exits and would otherwise be
        // impossible to associate with the closed terminal tab.
        let _ = thread::Builder::new()
            .name("chro-pty-cleanup".into())
            .spawn(move || {
                signal_descendants(pid, Signal::Hangup);
                let _ = killer.kill();
            });
    }
}

fn signal_descendants(root: Option<u32>, signal: Signal) {
    let Some(root) = root.map(Pid::from_u32) else {
        return;
    };
    let system = System::new_all();
    let mut descendants = system
        .processes()
        .keys()
        .filter_map(|pid| descendant_depth(&system, *pid, root).map(|depth| (*pid, depth)))
        .collect::<Vec<_>>();
    descendants.sort_by_key(|(_, depth)| std::cmp::Reverse(*depth));
    for (pid, _) in descendants {
        if let Some(process) = system.process(pid) {
            let _ = process.kill_with(signal);
        }
    }
}

fn descendant_depth(system: &System, candidate: Pid, root: Pid) -> Option<usize> {
    let mut current = candidate;
    let mut depth = 0;
    let limit = system.processes().len();
    while depth < limit {
        let parent = system.process(current)?.parent()?;
        depth += 1;
        if parent == root {
            return Some(depth);
        }
        current = parent;
    }
    None
}

fn spawn_reader<R: Read + Send + 'static>(
    mut reader: R,
    tx: EventSender,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("chro-pty-read".into())
        .spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx
                            .send_blocking(TerminalOutput::Bytes(buf[..n].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        })
        .expect("spawn pty reader thread")
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use futures::executor::block_on;

    use super::*;
    use crate::{ShellEnvSource, TerminalId};

    fn command_spec(script: &str) -> TerminalSpec {
        TerminalSpec {
            id: TerminalId::new(),
            command: CommandSpec::Command {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
            },
            working_directory: std::env::temp_dir(),
            env_source: ShellEnvSource::ProcessFallback,
            env_capture_timeout: Duration::from_secs(1),
            environment: Vec::new(),
            columns: 80,
            rows: 24,
        }
    }

    /// Everything the child printed, once its exit event arrives. Fails the
    /// test instead of hanging when the child never exits.
    fn output_until_exit(queue: EventQueue) -> (String, Option<i32>) {
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut output = Vec::new();
            let mut exit = None;
            while let Some(event) = block_on(queue.recv()) {
                match event {
                    TerminalOutput::Bytes(bytes) => output.extend(bytes),
                    TerminalOutput::Exited { code } => exit = Some(code),
                }
            }
            let _ = done_tx.send((output, exit));
        });
        let (output, exit) = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the child exits and its queue ends");
        let output = String::from_utf8_lossy(&output).into_owned();
        let code = exit.unwrap_or_else(|| panic!("no exit event; output was {output:?}"));
        (output, code)
    }

    #[test]
    fn child_observes_a_tty_and_receives_interactive_input() {
        let spec = command_spec(
            "test -t 0 && printf 'tty:%s\\n' \"$(stty size)\"; IFS= read -r line; printf 'got:%s\\n' \"$line\"",
        );
        let (mut pty, queue) = Pty::spawn(&spec).expect("spawn command in pty");
        pty.resize(100, 31).expect("resize pty");
        block_on(pty.write(b"hello\r".to_vec())).expect("write terminal input");

        let (output, _) = output_until_exit(queue);
        assert!(output.contains("tty:"), "stdin was not a tty: {output:?}");
        assert!(
            output.contains("got:hello"),
            "input was not delivered: {output:?}"
        );
    }

    #[test]
    fn the_child_starts_at_the_requested_size() {
        let spec = TerminalSpec {
            columns: 132,
            rows: 43,
            ..command_spec("stty size")
        };
        let (pty, queue) = Pty::spawn(&spec).expect("spawn command in pty");
        assert_eq!((pty.info().cols, pty.info().rows), (132, 43));
        let (output, code) = output_until_exit(queue);
        assert_eq!(code, Some(0));
        assert!(output.contains("43 132"), "stty size printed {output:?}");
    }

    #[test]
    fn extra_environment_reaches_the_child_but_terminal_identity_stays_host_owned() {
        let spec = TerminalSpec {
            environment: vec![
                ("CHRO_TERMINAL_EXTRA".into(), "extra value".into()),
                ("TERM".into(), "dumb".into()),
            ],
            ..command_spec("printf 'extra=%s term=%s\\n' \"$CHRO_TERMINAL_EXTRA\" \"$TERM\"")
        };
        let (_pty, queue) = Pty::spawn(&spec).expect("spawn command in pty");
        let (output, _) = output_until_exit(queue);
        assert!(
            output.contains("extra=extra value term=xterm-256color"),
            "child environment was {output:?}"
        );
    }

    #[test]
    fn descendant_lookup_walks_the_real_parent_chain() {
        let system = System::new_all();
        let current = sysinfo::get_current_pid().expect("current pid");
        let parent = system
            .process(current)
            .and_then(sysinfo::Process::parent)
            .expect("test process has a parent");
        assert_eq!(descendant_depth(&system, current, parent), Some(1));
    }
}
