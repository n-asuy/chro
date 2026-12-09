//! Authenticated single-instance handoff for macOS and Windows.
//!
//! The pinned Tauri shell forwards `chro://` argv to the first process and
//! otherwise focuses an existing window. GPUI supplies URL-open callbacks but
//! no cross-platform second-process rendezvous, so a locked profile-local file
//! and authenticated loopback listener provide that missing boundary.

use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use fs2::FileExt as _;
use serde::{Deserialize, Serialize};
use server_contract::util::constant_time_eq;

const SCHEMA_VERSION: u32 = 1;
const RECORD_NAME: &str = "single-instance-v1.json";
const LOCK_NAME: &str = "single-instance-v1.lock";
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

pub enum Claim {
    Primary(Guard),
    Forwarded,
    Disabled,
}

pub struct Guard {
    lock: File,
    record_path: PathBuf,
    token: String,
    stop: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct InstanceRecord {
    schema_version: u32,
    pid: u32,
    port: u16,
    token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ForwardMessage {
    token: String,
    urls: Vec<String>,
}

static ACTIVATE_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn claim_or_forward(args: &[std::ffi::OsString]) -> Result<Claim> {
    if env_flag("CHRO_DISABLE_SINGLE_INSTANCE") {
        return Ok(Claim::Disabled);
    }
    claim_or_forward_in(&settings::app_data_dir(), args)
}

fn claim_or_forward_in(directory: &Path, args: &[std::ffi::OsString]) -> Result<Claim> {
    std::fs::create_dir_all(directory)
        .with_context(|| format!("create single-instance directory {}", directory.display()))?;
    let lock_path = directory.join(LOCK_NAME);
    let record_path = directory.join(RECORD_NAME);
    let lock = private_open(&lock_path)?;
    match lock.try_lock_exclusive() {
        Ok(()) => become_primary(lock, record_path),
        Err(error) if lock_is_contended(&error) => {
            forward_to_primary(&record_path, args)?;
            Ok(Claim::Forwarded)
        }
        Err(error) => Err(error).context("lock Chro single-instance file"),
    }
}

fn lock_is_contended(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::WouldBlock {
        return true;
    }
    let expected = fs2::lock_contended_error();
    error.raw_os_error().is_some() && error.raw_os_error() == expected.raw_os_error()
}

fn become_primary(lock: File, record_path: PathBuf) -> Result<Claim> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .context("bind Chro single-instance listener")?;
    listener
        .set_nonblocking(true)
        .context("configure Chro single-instance listener")?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let record = InstanceRecord {
        schema_version: SCHEMA_VERSION,
        pid: std::process::id(),
        port: listener.local_addr()?.port(),
        token: token.clone(),
    };
    write_record(&record_path, &record)?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    std::thread::Builder::new()
        .name("chro-single-instance".into())
        .spawn(move || listener_loop(listener, &token, thread_stop))
        .context("spawn Chro single-instance listener")?;
    Ok(Claim::Primary(Guard {
        lock,
        record_path,
        token: record.token,
        stop,
    }))
}

fn listener_loop(listener: TcpListener, token: &str, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _address)) => handle_connection(stream, token),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                tracing::warn!(target: "single-instance", %error, "single-instance listener stopped");
                break;
            }
        }
    }
}

fn handle_connection(mut stream: TcpStream, token: &str) {
    // Accepted sockets can inherit the listener's nonblocking mode. A read
    // before the sender is scheduled must wait instead of rejecting handoff.
    if stream.set_nonblocking(false).is_err()
        || stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .is_err()
        || stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .is_err()
    {
        return;
    }
    let mut payload = Vec::new();
    if std::io::Read::take(&mut stream, (MAX_MESSAGE_BYTES + 1) as u64)
        .read_to_end(&mut payload)
        .is_err()
        || payload.len() > MAX_MESSAGE_BYTES
    {
        return;
    }
    let Ok(message) = serde_json::from_slice::<ForwardMessage>(&payload) else {
        return;
    };
    if !constant_time_eq(message.token.as_bytes(), token.as_bytes()) {
        return;
    }
    ::shell::deep_link::enqueue_urls(
        message
            .urls
            .into_iter()
            .filter(|url| url.starts_with("chro://"))
            .collect(),
    );
    ACTIVATE_REQUESTED.store(true, Ordering::Release);
    let _ = stream.write_all(b"ok");
}

fn forward_to_primary(record_path: &Path, args: &[std::ffi::OsString]) -> Result<()> {
    let record = read_record_with_retry(record_path)?;
    anyhow::ensure!(
        record.schema_version == SCHEMA_VERSION,
        "unsupported instance record"
    );
    let message = serde_json::to_vec(&ForwardMessage {
        token: record.token,
        urls: ::shell::deep_link::urls_from_args(args.iter().cloned()),
    })?;
    anyhow::ensure!(
        message.len() <= MAX_MESSAGE_BYTES,
        "instance handoff is too large"
    );
    let mut stream = TcpStream::connect_timeout(
        &(std::net::Ipv4Addr::LOCALHOST, record.port).into(),
        Duration::from_secs(2),
    )
    .context("connect to running Chro instance")?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(&message)?;
    stream.shutdown(Shutdown::Write)?;
    let mut acknowledgement = [0u8; 2];
    stream.read_exact(&mut acknowledgement)?;
    anyhow::ensure!(&acknowledgement == b"ok", "running Chro rejected handoff");
    Ok(())
}

fn read_record_with_retry(path: &Path) -> Result<InstanceRecord> {
    let mut last_error = None;
    for _ in 0..20 {
        match std::fs::read(path)
            .with_context(|| format!("read {}", path.display()))
            .and_then(|bytes| serde_json::from_slice(&bytes).context("decode instance record"))
        {
            Ok(record) => return Ok(record),
            Err(error) => last_error = Some(error),
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("instance record unavailable")))
}

fn private_open(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}

fn write_record(path: &Path, record: &InstanceRecord) -> Result<()> {
    let parent = path.parent().context("instance record has no parent")?;
    let temporary = parent.join(format!(".{RECORD_NAME}.{}.tmp", std::process::id()));
    let payload = serde_json::to_vec(record)?;
    let mut file = private_open(&temporary)?;
    file.set_len(0)?;
    file.write_all(&payload)?;
    file.sync_all()?;
    drop(file);
    // `rename` replaces an existing destination on Unix but not on Windows.
    // The profile lock is held here, so removing a stale record before the
    // atomic rename cannot race another valid primary. Secondary processes
    // already retry the record read while a primary is being established.
    #[cfg(windows)]
    if path.exists() {
        std::fs::remove_file(path)
            .with_context(|| format!("remove stale instance record {}", path.display()))?;
    }
    std::fs::rename(&temporary, path).with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    })
}

pub fn take_activation_request() -> bool {
    ACTIVATE_REQUESTED.swap(false, Ordering::AcqRel)
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let owned = std::fs::read(&self.record_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<InstanceRecord>(&bytes).ok())
            .is_some_and(|record| record.token == self.token);
        if owned {
            let _ = std::fs::remove_file(&self.record_path);
        }
        let _ = self.lock.unlock();
    }
}

/// A coordination failure must remain visible when launched without a terminal.
/// This window never opens settings, a database, or a second backend.
pub fn show_handoff_failure() {
    use gpui::{AppContext as _, WindowOptions};
    let locale =
        ui_core::i18n::Locale::from_language_tag(&std::env::var("LANG").unwrap_or_default());
    gpui_platform::application().run(move |cx| {
        ::shell::activation::app(cx);
        let result = cx.open_window(WindowOptions::default(), move |window, cx| {
            window.defer(cx, move |window, cx| {
                let close =
                    locale.original_text(ui_core::i18n::TranslationKey::SingleInstanceClose);
                let answer = window.prompt(
                    gpui::PromptLevel::Critical,
                    locale.original_text(ui_core::i18n::TranslationKey::SingleInstanceFailed),
                    None,
                    &[close],
                    cx,
                );
                cx.spawn(async move |cx| {
                    let _ = answer.await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
            cx.new(|_| HandoffFailureView)
        });
        if result.is_err() {
            cx.quit();
        }
    });
}

struct HandoffFailureView;

impl gpui::Render for HandoffFailureView {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_handoff_forwards_urls_and_activation() {
        let directory = tempfile::tempdir().unwrap();
        let first = match claim_or_forward_in(directory.path(), &["chro".into()]).unwrap() {
            Claim::Primary(guard) => guard,
            Claim::Forwarded | Claim::Disabled => panic!("first claimant was not primary"),
        };
        let args = [
            "chro".into(),
            "chro://home".into(),
            "https://example.com".into(),
        ];
        assert!(matches!(
            claim_or_forward_in(directory.path(), &args).unwrap(),
            Claim::Forwarded
        ));
        assert!(take_activation_request());
        assert_eq!(::shell::deep_link::drain_urls(), ["chro://home"]);
        drop(first);
        assert!(!directory.path().join(RECORD_NAME).exists());
    }

    #[test]
    fn accepted_nonblocking_socket_waits_for_delayed_payload() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (server, _) = listener.accept().unwrap();
        // Reproduce the mode inherited from a nonblocking listener on macOS.
        server.set_nonblocking(true).unwrap();
        assert_eq!(
            server.peek(&mut [0; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "the accepted socket starts nonblocking with no payload"
        );
        let (ready, started) = std::sync::mpsc::sync_channel(0);
        let worker = std::thread::spawn(move || {
            ready.send(()).unwrap();
            handle_connection(server, "delayed-token");
        });
        started.recv().unwrap();
        client
            .write_all(br#"{"token":"delayed-token","urls":[]}"#)
            .unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut reply = [0; 2];
        let result = client.read_exact(&mut reply);
        worker.join().unwrap();
        result.unwrap();
        assert_eq!(&reply, b"ok");
    }

    #[test]
    fn token_comparison_rejects_length_and_content_changes() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn fs2_platform_lock_contention_is_always_recognized() {
        assert!(lock_is_contended(&fs2::lock_contended_error()));
    }
}
