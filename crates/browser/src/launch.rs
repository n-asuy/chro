//! Launch a dedicated automation Chrome.
//!
//! Mirrors the `agent-browser` skill's `start_chrome_cdp_profile.sh`: a fresh
//! `--user-data-dir` on its own debugging port. A dedicated profile sidesteps
//! the Chrome 136+ default-profile CDP lockdown and the 144+ per-attach "Allow
//! remote debugging" dialog entirely — the trade-off is that it does not carry
//! the user's logged-in sessions (that is the "attach to existing Chrome" path,
//! deferred for the MVP).
//!
//! `--remote-allow-origins=*` is mandatory: since Chrome 111 the CDP WebSocket
//! upgrade is rejected (403) unless the request Origin is allow-listed, and a
//! non-browser client sends none.

use std::{net::TcpListener, path::PathBuf, process::Stdio};

use tokio::process::Child;

use crate::error::{BrowserError, Result};

/// How to launch the automation browser.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Profile directory. Created if absent; reused across launches so logins
    /// the user establishes in the automation browser persist.
    pub user_data_dir: PathBuf,
    /// Run without a visible window. The screencast still streams frames.
    pub headless: bool,
    /// Optional first navigation, opened as a positional argument.
    pub start_url: Option<String>,
    /// Additional command-line flags (for example renderer selection),
    /// appended after the fixed arguments and before `start_url`. Empty keeps
    /// the default launch unchanged.
    pub extra_args: Vec<String>,
}

/// A launched Chrome process plus the coordinates needed to connect.
pub struct ChromeProcess {
    child: Child,
    pub port: u16,
    pub user_data_dir: PathBuf,
}

impl ChromeProcess {
    /// Best-effort kill. Called on drop and on explicit shutdown.
    pub fn kill(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl Drop for ChromeProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Spawn Chrome with remote debugging enabled and return its handle.
pub async fn launch(config: LaunchConfig) -> Result<ChromeProcess> {
    let executable = find_chrome()?;
    std::fs::create_dir_all(&config.user_data_dir)
        .map_err(|e| BrowserError::Launch(format!("create user-data-dir failed: {e}")))?;
    let port = free_port()?;

    let mut cmd = process::tokio_command(&executable);
    cmd.args(chrome_args(&config, port));

    cmd.stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    // Chrome's own children outlive the parent on POSIX anyway; detach stdio so
    // a full pipe never blocks the browser.

    let child = cmd
        .spawn()
        .map_err(|e| BrowserError::Launch(format!("spawn {} failed: {e}", executable.display())))?;

    Ok(ChromeProcess {
        child,
        port,
        user_data_dir: config.user_data_dir,
    })
}

/// The full Chrome argument list: fixed flags, then `--headless=new` when
/// requested, then `extra_args`, then the optional start URL.
fn chrome_args(config: &LaunchConfig, port: u16) -> Vec<String> {
    let mut args = vec![
        format!("--remote-debugging-port={port}"),
        format!("--user-data-dir={}", config.user_data_dir.display()),
        // Allow the CDP WebSocket upgrade from a non-browser client (Chrome 111+).
        "--remote-allow-origins=*".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-popup-blocking".to_string(),
        // Keep the relaunch deterministic: never restore the previous session's
        // tabs, never nag about an unclean shutdown.
        "--no-startup-window=false".to_string(),
        "--disable-session-crashed-bubble".to_string(),
        "--hide-crash-restore-bubble".to_string(),
    ];
    if config.headless {
        args.push("--headless=new".to_string());
    }
    args.extend(config.extra_args.iter().cloned());
    if let Some(url) = &config.start_url {
        args.push(url.clone());
    }
    args
}

/// Reserve an ephemeral port by binding to `:0`, then release it for Chrome.
/// A brief TOCTOU window exists between release and Chrome's bind; acceptable
/// for a developer-local automation browser.
fn free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| BrowserError::Launch(format!("could not reserve a port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| BrowserError::Launch(format!("could not read reserved port: {e}")))?
        .port();
    Ok(port)
}

/// Locate a Chrome/Chromium binary. `CHRO_CHROME_PATH` wins; otherwise probe
/// the per-platform install locations.
fn find_chrome() -> Result<PathBuf> {
    if let Ok(path) = std::env::var("CHRO_CHROME_PATH") {
        let path = PathBuf::from(path);
        if path.exists() {
            return Ok(path);
        }
        return Err(BrowserError::ChromeNotFound(format!(
            "CHRO_CHROME_PATH={} does not exist",
            path.display()
        )));
    }

    for candidate in chrome_candidates() {
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    if let Some(found) = which_chrome() {
        return Ok(found);
    }
    Err(BrowserError::ChromeNotFound(
        "checked the standard install paths and $PATH".to_string(),
    ))
}

#[cfg(target_os = "macos")]
fn chrome_candidates() -> Vec<PathBuf> {
    [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

#[cfg(target_os = "windows")]
fn chrome_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for env in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(env) {
            paths.push(PathBuf::from(&base).join("Google/Chrome/Application/chrome.exe"));
            paths.push(PathBuf::from(&base).join("Microsoft/Edge/Application/msedge.exe"));
        }
    }
    paths
}

#[cfg(all(unix, not(target_os = "macos")))]
fn chrome_candidates() -> Vec<PathBuf> {
    [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/microsoft-edge",
        "/snap/bin/chromium",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

/// Fall back to `$PATH` resolution for less common install layouts.
fn which_chrome() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["chrome.exe", "msedge.exe"]
    } else {
        &[
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
    };
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(extra_args: Vec<String>) -> LaunchConfig {
        LaunchConfig {
            user_data_dir: PathBuf::from("/tmp/chro-profile"),
            headless: true,
            start_url: Some("https://example.com/".to_string()),
            extra_args,
        }
    }

    #[test]
    fn default_arguments_are_unchanged_without_extra_args() {
        assert_eq!(
            chrome_args(&config(Vec::new()), 9222),
            [
                "--remote-debugging-port=9222",
                "--user-data-dir=/tmp/chro-profile",
                "--remote-allow-origins=*",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-popup-blocking",
                "--no-startup-window=false",
                "--disable-session-crashed-bubble",
                "--hide-crash-restore-bubble",
                "--headless=new",
                "https://example.com/",
            ]
        );
    }

    #[test]
    fn extra_args_follow_the_fixed_arguments_and_precede_the_start_url() {
        let args = chrome_args(
            &config(vec![
                "--use-angle=swiftshader".to_string(),
                "--force-device-scale-factor=2".to_string(),
            ]),
            9222,
        );
        let fixed = chrome_args(&config(Vec::new()), 9222);
        let (url, fixed_flags) = fixed.split_last().expect("start url present");
        assert_eq!(&args[..fixed_flags.len()], fixed_flags);
        assert_eq!(
            &args[fixed_flags.len()..],
            [
                "--use-angle=swiftshader",
                "--force-device-scale-factor=2",
                url.as_str(),
            ]
        );
    }
}
