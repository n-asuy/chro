//! Child processes that never open a console window.
//!
//! On Windows the desktop executable is a GUI-subsystem image, and so is the
//! backend it re-executes itself as. A GUI-subsystem process has no console,
//! so every console program it starts (git, the agent CLIs, and whatever those
//! start in turn) gets a new, visible console window unless it is created with
//! `CREATE_NO_WINDOW`. The flag has to be set where the child is created:
//! setting it on the backend process does nothing, because Windows ignores it
//! for GUI-subsystem images.
//!
//! Every child process in the workspace is created through this crate, and
//! `clippy.toml` rejects the direct constructors, so a new call site cannot
//! forget the flag. On other platforms these functions are the plain
//! constructors.

// The one place allowed to call the constructors clippy.toml disallows.
#![allow(clippy::disallowed_methods)]

use std::ffi::OsStr;

use command_group::{builder::CommandGroupBuilder, AsyncCommandGroup};

/// `CREATE_NO_WINDOW` from the Win32 process creation flags: the child gets a
/// console of its own that has no window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A [`std::process::Command`] whose child has no console window.
pub fn std_command(program: impl AsRef<OsStr>) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = std::process::Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    std::process::Command::new(program)
}

/// A [`tokio::process::Command`] whose child has no console window.
pub fn tokio_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut command = tokio::process::Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    tokio::process::Command::new(program)
}

/// Spawn `command` as a process group (a job object on Windows) without a
/// console window.
///
/// The group builder replaces the command's creation flags with its own when
/// it spawns, so the flag set by [`tokio_command`] would be lost; it is set
/// on the builder instead.
pub fn group(
    command: &mut tokio::process::Command,
) -> CommandGroupBuilder<'_, tokio::process::Command> {
    #[cfg(windows)]
    {
        let mut builder = command.group();
        builder.creation_flags(CREATE_NO_WINDOW);
        builder
    }
    #[cfg(not(windows))]
    command.group()
}
