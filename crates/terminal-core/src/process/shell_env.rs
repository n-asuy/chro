//! Login-shell environment capture for GUI-launched terminal processes.
//!
//! A macOS application does not necessarily inherit the environment that the
//! user's interactive shell establishes. Keep this probe separate from PTY
//! creation so callers can run the whole spawn path away from the UI thread.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::sync::mpsc;
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

#[cfg(unix)]
const OUTPUT_TIMEOUT: Duration = Duration::from_millis(500);
#[cfg(unix)]
const START_MARKER: &[u8] = b"\x1eCHRO_ENV_START\x1e\0";
#[cfg(unix)]
const END_MARKER: &[u8] = b"\x1eCHRO_ENV_END\x1e\0";
#[cfg(unix)]
const PRINT_ENV_COMMAND: &str = concat!(
    "printf '\\036CHRO_ENV_START\\036\\000'; ",
    "env -0; ",
    "printf '\\036CHRO_ENV_END\\036\\000'"
);

/// Resolve the user's login shell without assuming that a GUI launch has set
/// `SHELL`. The fallback intentionally follows the platform default.
pub fn login_shell_program() -> OsString {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                OsString::from("/bin/zsh")
            } else if cfg!(windows) {
                OsString::from("cmd.exe")
            } else {
                OsString::from("/bin/sh")
            }
        })
}

/// Capture the environment after the user's login and interactive startup
/// files have run in `working_directory`.
///
/// Startup files can print arbitrary text. Sentinels delimit only the NUL
/// encoded `env` payload, avoiding accidental parsing of that noise. The child
/// is bounded by a timeout so a broken shell configuration cannot stall Chro.
#[cfg(unix)]
pub fn capture_login_shell_environment(
    shell: &OsStr,
    working_directory: &Path,
    timeout: Duration,
) -> io::Result<BTreeMap<OsString, OsString>> {
    capture_with_clock(
        shell,
        working_directory,
        timeout,
        Instant::now,
        std::thread::sleep,
    )
}

#[cfg(unix)]
fn capture_with_clock(
    shell: &OsStr,
    working_directory: &Path,
    timeout: Duration,
    mut now: impl FnMut() -> Instant,
    mut wait: impl FnMut(Duration),
) -> io::Result<BTreeMap<OsString, OsString>> {
    let mut child = ::process::std_command(shell)
        .args(["-l", "-i", "-c", PRINT_ENV_COMMAND])
        .current_dir(working_directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("login shell stdout was not captured"))?;
    let (output_tx, output_rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("chro-shell-env-read".into())
        .spawn(move || {
            let mut output = Vec::new();
            let result = stdout.read_to_end(&mut output).map(|_| output);
            let _ = output_tx.send(result);
        })?;

    let deadline = now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "login shell environment capture timed out",
            ));
        }
        wait(Duration::from_millis(10));
    };
    if !status.success() {
        return Err(io::Error::other(format!(
            "login shell environment capture exited with {status}"
        )));
    }
    let output = output_rx
        .recv_timeout(OUTPUT_TIMEOUT)
        .map_err(|_| io::Error::other("login shell environment output did not close"))??;
    parse_environment(&output)
}

#[cfg(windows)]
pub fn capture_login_shell_environment(
    _shell: &OsStr,
    _working_directory: &Path,
    _timeout: Duration,
) -> io::Result<BTreeMap<OsString, OsString>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "login shell environment capture is not available on Windows",
    ))
}

#[cfg(unix)]
fn parse_environment(output: &[u8]) -> io::Result<BTreeMap<OsString, OsString>> {
    use std::os::unix::ffi::OsStringExt;

    let start = find_bytes(output, START_MARKER)
        .map(|offset| offset + START_MARKER.len())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing env start marker"))?;
    let end = find_bytes(&output[start..], END_MARKER)
        .map(|offset| start + offset)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing env end marker"))?;
    let mut environment = BTreeMap::new();
    for entry in output[start..end].split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(separator) = entry.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        if separator == 0 {
            continue;
        }
        environment.insert(
            OsString::from_vec(entry[..separator].to_vec()),
            OsString::from_vec(entry[separator + 1..].to_vec()),
        );
    }
    if environment.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "login shell returned an empty environment",
        ));
    }
    Ok(environment)
}

#[cfg(unix)]
fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn executable_script(contents: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let directory =
            std::env::temp_dir().join(format!("chro-shell-env-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&directory).expect("create shell fixture directory");
        let script = directory.join("fixture-shell");
        fs::write(&script, contents).expect("write shell fixture");
        let mut permissions = fs::metadata(&script)
            .expect("stat shell fixture")
            .permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&script, permissions).expect("make shell fixture executable");
        (directory, script)
    }

    #[test]
    fn parses_only_the_sentinel_delimited_nul_payload() {
        let output = b"startup noise\n\x1eCHRO_ENV_START\x1e\0PATH=/custom/bin\0EMPTY=\0EQ=a=b\0\x1eCHRO_ENV_END\x1e\0prompt noise";
        let environment = parse_environment(output).expect("parse environment");

        assert_eq!(
            environment.get(OsStr::new("PATH")),
            Some(&OsString::from("/custom/bin"))
        );
        assert_eq!(
            environment.get(OsStr::new("EMPTY")),
            Some(&OsString::from(""))
        );
        assert_eq!(
            environment.get(OsStr::new("EQ")),
            Some(&OsString::from("a=b"))
        );
        assert_eq!(environment.len(), 3);
    }

    #[test]
    fn rejects_unframed_or_empty_output() {
        assert_eq!(
            parse_environment(b"PATH=/usr/bin\0").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            parse_environment(b"\x1eCHRO_ENV_START\x1e\0\x1eCHRO_ENV_END\x1e\0")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn captures_framed_environment_in_the_requested_working_directory() {
        let (fixture_directory, shell) = executable_script(
            "#!/bin/sh\nCAPTURE_PROBE=from-login-shell\nexport CAPTURE_PROBE\nprintf '\\036CHRO_ENV_START\\036\\000'\nenv -0\nprintf '\\036CHRO_ENV_END\\036\\000'\n",
        );
        let working_directory = fixture_directory.join("cwd");
        fs::create_dir(&working_directory).expect("create fixture cwd");

        let environment = capture_login_shell_environment(
            shell.as_os_str(),
            &working_directory,
            Duration::from_secs(10),
        )
        .expect("capture fixture environment");

        assert_eq!(
            environment.get(OsStr::new("CAPTURE_PROBE")),
            Some(&OsString::from("from-login-shell"))
        );
        assert_eq!(
            environment.get(OsStr::new("PWD")),
            Some(
                &working_directory
                    .canonicalize()
                    .expect("canonicalize fixture cwd")
                    .into_os_string()
            )
        );
        fs::remove_dir_all(fixture_directory).expect("remove shell fixture directory");
        for (case, script, kind) in [
            ("failed shell", "#!/bin/sh\nexit 7\n", io::ErrorKind::Other),
            (
                "unframed shell",
                "#!/bin/sh\nprintf malformed\n",
                io::ErrorKind::InvalidData,
            ),
        ] {
            let (directory, shell) = executable_script(script);
            let failure = capture_login_shell_environment(
                shell.as_os_str(),
                &directory,
                Duration::from_secs(10),
            )
            .unwrap_err();
            assert_eq!(failure.kind(), kind, "{case}");
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn terminates_a_stalled_login_shell_at_the_configured_deadline() {
        let (fixture_directory, shell) = executable_script("#!/bin/sh\nwhile :; do :; done\n");
        let started = Instant::now();
        let clock = std::cell::Cell::new(started);
        let timeout = Duration::from_millis(30);
        let error = capture_with_clock(
            shell.as_os_str(),
            &fixture_directory,
            timeout,
            || clock.get(),
            |duration| clock.set(clock.get() + duration),
        )
        .expect_err("stalled shell must time out");

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(clock.get().duration_since(started), timeout);
        fs::remove_dir_all(fixture_directory).expect("remove shell fixture directory");
    }
}
