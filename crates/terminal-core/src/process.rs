//! The desktop process layer: a platform PTY, login-shell environment capture,
//! the spawn supervisor and the reader-thread output queue.
//!
//! Everything here owns OS processes, threads or file descriptors, so it is
//! compiled only with the `native-pty` feature. A host without PTYs uses the
//! portable model, input encoders and transcript alone.

pub mod event_queue;
pub mod pty;
pub mod pty_info;
pub mod shell_env;
pub mod spawn_supervisor;

use self::pty::{Pty, PtyError};

/// The observable lifecycle of a terminal, mirroring the reconstructed state
/// machine. The view renders each state without blocking on the process.
pub enum TerminalViewState {
    Loading,
    WaitingForShellEnv,
    Spawning,
    Ready(Pty),
    Error(PtyError),
}

impl TerminalViewState {
    pub fn label(&self) -> &'static str {
        match self {
            TerminalViewState::Loading => "loading",
            TerminalViewState::WaitingForShellEnv => "waiting-for-shell-env",
            TerminalViewState::Spawning => "spawning",
            TerminalViewState::Ready(_) => "ready",
            TerminalViewState::Error(_) => "error",
        }
    }
}
