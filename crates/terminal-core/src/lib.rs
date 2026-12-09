//! Headless terminal core: the VT model, input encoders, transcript and spawn
//! specification, plus (with the default `native-pty` feature) spawn
//! supervision, the child process/pty layer, and the output event queue.
//!
//! Reproduces the reconstructed terminal design where a view can exist before
//! its process is ready: the spawn is a supervised state machine with
//! backpressure, login-shell env capture is a separate (slow) concern, and the
//! UI observes a `TerminalViewState`. The GPUI surface lives in
//! `terminal-view`; this crate touches no UI framework.
//!
//! Without `native-pty` the crate has no process, thread or file-descriptor
//! dependency, so it builds for hosts that cannot spawn a PTY.

pub mod ansi_text;
pub mod input;
pub mod model;
#[cfg(feature = "native-pty")]
pub mod process;
pub mod transcript;

pub use ansi_text::{parse_ansi_text, AnsiText, AnsiTextSpan};
pub use input::{
    encode_key, encode_mouse, encode_mouse_with_protocol, Key, Modifiers, MouseButton, MouseEvent,
    MouseEventKind, MouseProtocol,
};
pub use model::{
    Cell, Color, Cursor, CursorShape, GridSnapshot, SearchMatch, Selection, Style, TerminalModel,
    TerminalModes,
};
#[cfg(feature = "native-pty")]
pub use process::{
    event_queue::EventQueue,
    pty::{Pty, PtyError},
    pty_info::PtyInfo,
    spawn_supervisor::{SpawnPressure, TerminalSpawnSupervisor},
    TerminalViewState,
};
pub use transcript::{TerminalTranscript, DEFAULT_MAX_TRANSCRIPT_BYTES};

use std::path::PathBuf;
use std::time::Duration;

use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TerminalId(pub Uuid);

impl TerminalId {
    pub fn new() -> Self {
        TerminalId(Uuid::new_v4())
    }
}

impl Default for TerminalId {
    fn default() -> Self {
        Self::new()
    }
}

/// What a terminal runs: an interactive shell, or a one-shot command.
#[derive(Debug, Clone)]
pub enum CommandSpec {
    LoginShell,
    Command { program: String, args: Vec<String> },
}

/// Where the spawned process inherits its environment from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEnvSource {
    LoginShell,
    ProcessFallback,
}

/// A chunk emitted by the child process, or its exit.
#[derive(Debug, Clone)]
pub enum TerminalOutput {
    Bytes(Vec<u8>),
    Exited { code: Option<i32> },
}

/// The inputs needed to spawn a terminal.
#[derive(Debug, Clone)]
pub struct TerminalSpec {
    pub id: TerminalId,
    pub command: CommandSpec,
    pub working_directory: PathBuf,
    pub env_source: ShellEnvSource,
    /// Maximum time spent running login-shell startup files before falling
    /// back to the environment inherited by the desktop process.
    pub env_capture_timeout: Duration,
    /// Variables added on top of the inherited or captured environment. The
    /// terminal identity variables (`TERM`, `COLORTERM`, `TERM_PROGRAM`,
    /// `TERM_PROGRAM_VERSION`, `CHRO_TERM`) stay host-owned and win.
    pub environment: Vec<(String, String)>,
    /// Initial grid size; the child starts at this size, so its first
    /// output is laid out for the grid that displays it. Zero becomes one.
    pub columns: u16,
    pub rows: u16,
}
