//! Every child process starts without a console window.
//!
//! The test binary runs itself as the child: with `PROBE_ENV` set, the `probe`
//! test prints whether its process has a console window. Under a parent that
//! owns a console (cargo test, a terminal, an SSH session) a child created
//! without `CREATE_NO_WINDOW` shares that console and so reports a window; a
//! child created with it reports none. In the desktop app, whose parent has no
//! console at all, the same flag is what keeps each child from opening a new
//! visible one.

#![cfg(windows)]

use std::process::Output;

const PROBE_ENV: &str = "CHRO_PROCESS_CONSOLE_PROBE";
const HAS_WINDOW: &str = "console-window=yes";
const NO_WINDOW: &str = "console-window=no";

#[test]
fn probe() {
    if std::env::var_os(PROBE_ENV).is_none() {
        return;
    }
    // SAFETY: GetConsoleWindow has no preconditions.
    let window = unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() };
    println!(
        "{}",
        if window.is_null() {
            NO_WINDOW
        } else {
            HAS_WINDOW
        }
    );
}

fn probe_args() -> [&'static str; 4] {
    ["probe", "--exact", "--nocapture", "--test-threads=1"]
}

fn reported(output: Output) -> &'static str {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "probe failed: {stdout}");
    if stdout.contains(NO_WINDOW) {
        NO_WINDOW
    } else if stdout.contains(HAS_WINDOW) {
        HAS_WINDOW
    } else {
        panic!("probe printed no answer: {stdout}");
    }
}

fn this_test_binary() -> std::path::PathBuf {
    std::env::current_exe().expect("test binary path")
}

#[test]
fn std_command_has_no_console_window() {
    let output = process::std_command(this_test_binary())
        .args(probe_args())
        .env(PROBE_ENV, "1")
        .output()
        .expect("run probe");
    assert_eq!(reported(output), NO_WINDOW);
}

#[tokio::test(flavor = "current_thread")]
async fn tokio_command_has_no_console_window() {
    let output = process::tokio_command(this_test_binary())
        .args(probe_args())
        .env(PROBE_ENV, "1")
        .output()
        .await
        .expect("run probe");
    assert_eq!(reported(output), NO_WINDOW);
}

#[tokio::test(flavor = "current_thread")]
async fn process_group_has_no_console_window() {
    let mut command = process::tokio_command(this_test_binary());
    command
        .args(probe_args())
        .env(PROBE_ENV, "1")
        .stdout(std::process::Stdio::piped());
    let child = process::group(&mut command)
        .spawn()
        .expect("spawn probe group");
    let output = child.wait_with_output().await.expect("wait for probe");
    assert_eq!(reported(output), NO_WINDOW);
}
