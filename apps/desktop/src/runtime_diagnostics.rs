//! Process-level crash diagnostics installed before the first window.

use std::backtrace::Backtrace;
use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing_subscriber::fmt::writer::{MakeWriter, MakeWriterExt as _};

const LATEST_PANIC: &str = "latest-panic.txt";
const REPORTED_PANIC: &str = "reported-panic.txt";
/// Every report starts with this line prefix.
const PANIC_REPORT_HEADER: &str = "Chro GPUI ";
/// The reported history keeps its newest reports within this size, all of
/// which a diagnostic bundle carries.
const REPORTED_PANIC_MAX_BYTES: usize = EXPORT_BYTES_PER_FILE as usize;
const CURRENT_LOG: &str = "chro.log";
const LOG_MAX_BYTES: u64 = 1024 * 1024;
const LOG_ARCHIVES: usize = 5;
const EXPORT_BYTES_PER_FILE: u64 = 512 * 1024;
const EXPORT_SUMMARY_MAX_BYTES: usize = 128 * 1024;

/// Initialize human-readable stderr output and a privacy-scrubbed bounded
/// local log. File logging is best effort: an unwritable data directory must
/// never prevent the window from opening.
pub fn init_tracing(open_file_limit: Option<u64>) {
    let filter = tracing_subscriber::EnvFilter::try_from_env("CHRO_LOG")
        .or_else(|_| tracing_subscriber::EnvFilter::try_from_default_env())
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let subscriber = tracing_subscriber::fmt().with_env_filter(filter);
    let result = match DiagnosticLogWriter::new(logs_directory(), LOG_MAX_BYTES, LOG_ARCHIVES) {
        Ok(file) => subscriber.with_writer(std::io::stderr.and(file)).try_init(),
        Err(_) => subscriber.with_writer(std::io::stderr).try_init(),
    };
    match result {
        Ok(()) => tracing::info!(
            target: "diagnostics",
            app_version = env!("CARGO_PKG_VERSION"),
            source_commit = server_contract::SOURCE_COMMIT,
            contract_revision = server_contract::CONTRACT_REV,
            open_file_limit,
            "Chro diagnostics initialized"
        ),
        Err(error) => eprintln!("failed to install Chro diagnostics subscriber: {error}"),
    }
}

#[derive(Clone)]
struct DiagnosticLogWriter {
    state: Arc<Mutex<LogState>>,
}

struct LogState {
    directory: PathBuf,
    current: PathBuf,
    file: Option<File>,
    bytes: u64,
    max_bytes: u64,
    archives: usize,
}

impl DiagnosticLogWriter {
    fn new(directory: PathBuf, max_bytes: u64, archives: usize) -> io::Result<Self> {
        create_private_directory(&directory)?;
        let current = directory.join(CURRENT_LOG);
        let mut state = LogState {
            directory,
            current,
            file: None,
            bytes: 0,
            max_bytes: max_bytes.max(1),
            archives,
        };
        state.open_current()?;
        if state.bytes >= state.max_bytes {
            state.rotate()?;
        }
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
        })
    }

    fn write_event(&self, bytes: &[u8]) -> io::Result<()> {
        let text = scrub_diagnostic_text(&String::from_utf8_lossy(bytes));
        let bytes = text.as_bytes();
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("diagnostic log lock poisoned"))?;
        if state.bytes > 0 && state.bytes.saturating_add(bytes.len() as u64) > state.max_bytes {
            state.rotate()?;
        }
        let Some(file) = state.file.as_mut() else {
            return Err(io::Error::other("diagnostic log is closed"));
        };
        file.write_all(bytes)?;
        file.flush()?;
        state.bytes = state.bytes.saturating_add(bytes.len() as u64);
        Ok(())
    }
}

struct DiagnosticEventWriter {
    sink: DiagnosticLogWriter,
    buffer: Vec<u8>,
    committed: bool,
}

impl DiagnosticEventWriter {
    fn commit(&mut self) -> io::Result<()> {
        if self.committed {
            return Ok(());
        }
        self.committed = true;
        self.sink.write_event(&self.buffer)
    }
}

impl Write for DiagnosticEventWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.commit()
    }
}

impl Drop for DiagnosticEventWriter {
    fn drop(&mut self) {
        let _ = self.commit();
    }
}

impl<'a> MakeWriter<'a> for DiagnosticLogWriter {
    type Writer = DiagnosticEventWriter;

    fn make_writer(&'a self) -> Self::Writer {
        DiagnosticEventWriter {
            sink: self.clone(),
            buffer: Vec::with_capacity(512),
            committed: false,
        }
    }
}

impl LogState {
    fn open_current(&mut self) -> io::Result<()> {
        let file = open_private_append(&self.current)?;
        self.bytes = file.metadata()?.len();
        self.file = Some(file);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
            let _ = file.sync_data();
        }
        if self.archives > 0 {
            let oldest = self
                .directory
                .join(format!("{CURRENT_LOG}.{}", self.archives));
            if oldest.exists() {
                std::fs::remove_file(oldest)?;
            }
            for index in (1..self.archives).rev() {
                let source = self.directory.join(format!("{CURRENT_LOG}.{index}"));
                if source.exists() {
                    std::fs::rename(
                        source,
                        self.directory.join(format!("{CURRENT_LOG}.{}", index + 1)),
                    )?;
                }
            }
            if self.current.exists() {
                std::fs::rename(
                    &self.current,
                    self.directory.join(format!("{CURRENT_LOG}.1")),
                )?;
            }
        } else if self.current.exists() {
            std::fs::remove_file(&self.current)?;
        }
        self.open_current()
    }
}

pub fn logs_directory() -> PathBuf {
    settings::app_data_dir().join("logs")
}

pub fn diagnostics_bundle_default_name() -> String {
    format!("chro-diagnostics-{}.txt", now_unix_ms())
}

/// Export only bounded, scrubbed runtime logs and crash metadata. Settings,
/// workspace paths, prompts, file contents, bearer tokens and credentials are
/// deliberately excluded.
pub fn export_diagnostic_bundle(destination: &Path, runtime_summary: &str) -> io::Result<()> {
    export_diagnostic_bundle_from(destination, &diagnostic_source_paths(), runtime_summary)
}

fn export_diagnostic_bundle_from(
    destination: &Path,
    sources: &[PathBuf],
    runtime_summary: &str,
) -> io::Result<()> {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = destination.with_file_name(format!(
        ".{}.{}.tmp",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("chro-diagnostics"),
        std::process::id()
    ));
    let mut output = open_private_truncate(&temporary)?;
    writeln!(output, "Chro diagnostics bundle v1")?;
    writeln!(output, "generated_unix_ms: {}", now_unix_ms())?;
    writeln!(output, "app_version: {}", env!("CARGO_PKG_VERSION"))?;
    writeln!(output, "platform: {}", std::env::consts::OS)?;
    writeln!(output, "source_commit: {}", server_contract::SOURCE_COMMIT)?;
    writeln!(
        output,
        "contract_revision: {}",
        server_contract::CONTRACT_REV
    )?;
    writeln!(
        output,
        "privacy: paths and recognized credential forms are redacted\n"
    )?;

    let summary = scrub_diagnostic_text(runtime_summary);
    let mut summary_end = summary.len().min(EXPORT_SUMMARY_MAX_BYTES);
    while !summary.is_char_boundary(summary_end) {
        summary_end -= 1;
    }
    writeln!(output, "===== runtime-summary.json =====")?;
    output.write_all(&summary.as_bytes()[..summary_end])?;
    if !summary[..summary_end].ends_with('\n') {
        writeln!(output)?;
    }
    writeln!(output)?;

    for path in sources {
        let Ok(content) = read_tail(path, EXPORT_BYTES_PER_FILE) else {
            continue;
        };
        let label = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("diagnostic");
        writeln!(output, "===== {label} =====")?;
        output.write_all(scrub_diagnostic_text(&content).as_bytes())?;
        if !content.ends_with('\n') {
            writeln!(output)?;
        }
        writeln!(output)?;
    }
    output.flush()?;
    output.sync_all()?;
    if destination.exists() {
        std::fs::remove_file(destination)?;
    }
    std::fs::rename(&temporary, destination).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

fn diagnostic_source_paths() -> Vec<PathBuf> {
    let directory = logs_directory();
    let mut paths = (1..=LOG_ARCHIVES)
        .rev()
        .map(|index| directory.join(format!("{CURRENT_LOG}.{index}")))
        .collect::<Vec<_>>();
    paths.push(directory.join(CURRENT_LOG));
    paths.push(reported_panic_path());
    paths
}

fn read_tail(path: &Path, max_bytes: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let start = length.saturating_sub(max_bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity((length - start).try_into().unwrap_or(0));
    file.read_to_end(&mut bytes)?;
    if start > 0 {
        if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') {
            bytes.drain(..=newline);
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn now_unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

#[cfg(unix)]
fn create_private_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_directory(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

#[cfg(unix)]
fn open_private_append(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private_append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

#[cfg(unix)]
fn open_private_truncate(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private_truncate(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
}

pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let report = format_panic_report(info);
        tracing::error!(target: "diagnostics", "{report}");
        persist_panic_report(&report);
        default(info);
    }));
}

/// Consume the pending crash marker once. The reported copy remains available
/// for support and diagnostic-bundle collection without reopening the modal on
/// every subsequent launch.
pub fn take_previous_panic_report() -> Option<String> {
    take_pending_panic_reports(&crash_directory())
}

pub fn reported_panic_path() -> PathBuf {
    crash_directory().join(REPORTED_PANIC)
}

pub fn mark_current_panic_reported() {
    let _ = take_pending_panic_reports(&crash_directory());
}

/// Move the reports this or an earlier run left pending to the end of the
/// reported history and return them, oldest first.
fn take_pending_panic_reports(directory: &Path) -> Option<String> {
    let source = directory.join(LATEST_PANIC);
    let pending = scrub_diagnostic_text(&std::fs::read_to_string(&source).ok()?);
    let reported = directory.join(REPORTED_PANIC);
    // Old builds may have left an unsanitized report. Rewrite the support copy
    // before it can be previewed or copied from the recovery surface.
    let mut history = std::fs::read_to_string(&reported)
        .map(|history| scrub_diagnostic_text(&history))
        .unwrap_or_default();
    if !history.is_empty() && !history.ends_with('\n') {
        history.push('\n');
    }
    history.push_str(&pending);
    let history = recent_panic_reports(&history, REPORTED_PANIC_MAX_BYTES);
    let temporary = directory.join(format!(".{REPORTED_PANIC}.{}.tmp", std::process::id()));
    let written = open_private_truncate(&temporary).and_then(|mut file| {
        file.write_all(history.as_bytes())?;
        file.sync_all()
    });
    if written
        .and_then(|()| std::fs::rename(&temporary, &reported))
        .is_err()
    {
        let _ = std::fs::remove_file(&temporary);
    }
    // Pending reports are shown once, even when the history cannot be written.
    let _ = std::fs::remove_file(&source);
    Some(pending)
}

/// The newest whole reports of `history` that fit in `max_bytes`.
fn recent_panic_reports(history: &str, max_bytes: usize) -> &str {
    let mut cut = history.len().saturating_sub(max_bytes);
    if cut == 0 {
        return history;
    }
    while !history.is_char_boundary(cut) {
        cut += 1;
    }
    if history.as_bytes()[cut - 1] == b'\n' && history[cut..].starts_with(PANIC_REPORT_HEADER) {
        return &history[cut..];
    }
    history[cut..]
        .find(&format!("\n{PANIC_REPORT_HEADER}"))
        .map_or("", |start| &history[cut + start + 1..])
}

fn format_panic_report(info: &PanicHookInfo<'_>) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let location = info
        .location()
        .map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        })
        .unwrap_or_else(|| "unknown".into());
    let message = ::shell::diagnostic_text::panic_message(info.payload());
    scrub_diagnostic_text(&format!(
        "{PANIC_REPORT_HEADER}{} panic\ntimestamp_ms: {timestamp}\nthread: {:?}\nlocation: {location}\nmessage: {message}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        std::thread::current().name().unwrap_or("unnamed"),
        Backtrace::force_capture()
    ))
}

/// Remove secrets and user-home paths before a diagnostic reaches disk,
/// clipboard, logs, feedback, or the local API. This intentionally favors
/// over-redaction; a support trace never needs the value of a credential.
pub fn scrub_diagnostic_text(input: &str) -> String {
    let mut output = input.to_owned();
    // Native Windows processes need not have HOME. Include the platform's
    // profile directory as well as an explicitly configured HOME.
    let homes = [
        std::env::var("HOME").ok(),
        directories::BaseDirs::new().and_then(|dirs| dirs.home_dir().to_str().map(str::to_owned)),
    ];
    for home in homes.into_iter().flatten().filter(|home| !home.is_empty()) {
        output = redact_home_path(&output, &home);
    }
    ::shell::diagnostic_text::redact_credentials(&output)
}

fn redact_home_path(input: &str, home: &str) -> String {
    // Logs can contain native paths, URL-style separators, or JSON escapes.
    let forward = home.replace('\\', "/");
    let escaped = home.replace('\\', "\\\\");
    [home, forward.as_str(), escaped.as_str()]
        .into_iter()
        .fold(input.to_owned(), |text, path| text.replace(path, "<home>"))
}

fn crash_directory() -> PathBuf {
    settings::app_data_dir().join("crashes")
}

fn persist_panic_report(report: &str) {
    record_panic_report(&crash_directory(), report);
}

/// Append `report` to the pending reports. A panic that cannot unwind panics
/// again before the abort, so the first report, which holds the cause, must
/// survive the second.
fn record_panic_report(directory: &Path, report: &str) {
    let mut report = scrub_diagnostic_text(report);
    if !report.ends_with('\n') {
        report.push('\n');
    }
    if create_private_directory(directory).is_err() {
        return;
    }
    if let Ok(mut file) = open_private_append(&directory.join(LATEST_PANIC)) {
        let _ = file.write_all(report.as_bytes());
        let _ = file.sync_data();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic in a function that cannot unwind panics a second time before
    /// the process aborts. The first report holds the cause, so neither the
    /// pending reports nor the reported history may overwrite one another.
    #[test]
    fn every_panic_report_is_kept() {
        let directory = tempfile::tempdir().unwrap();
        let crashes = directory.path().join("crashes");
        record_panic_report(&crashes, "Chro GPUI 1 panic\nmessage: inner cause\n");
        record_panic_report(&crashes, "Chro GPUI 1 panic\nmessage: cannot unwind\n");
        let pending = take_pending_panic_reports(&crashes).unwrap();
        assert!(pending.contains("inner cause"), "{pending}");
        assert!(pending.contains("cannot unwind"), "{pending}");
        assert!(take_pending_panic_reports(&crashes).is_none());

        record_panic_report(&crashes, "Chro GPUI 1 panic\nmessage: next launch\n");
        assert!(take_pending_panic_reports(&crashes)
            .unwrap()
            .contains("next launch"));
        let reported = std::fs::read_to_string(crashes.join(REPORTED_PANIC)).unwrap();
        let order = ["inner cause", "cannot unwind", "next launch"]
            .map(|message| reported.find(message).expect(message));
        assert!(order.is_sorted(), "{reported}");
    }

    #[test]
    fn the_reported_history_keeps_its_newest_whole_reports() {
        let newest = "Chro GPUI 1 panic\nmessage: new\n";
        let history = format!("Chro GPUI 1 panic\nmessage: old\n{newest}");
        assert_eq!(recent_panic_reports(&history, history.len()), history);
        assert_eq!(recent_panic_reports(&history, newest.len() + 3), newest);
        assert_eq!(recent_panic_reports(&history, newest.len()), newest);
        assert_eq!(recent_panic_reports(&history, 3), "");
    }

    #[test]
    fn diagnostics_scrub_home_bearer_query_json_and_known_secret_tokens() {
        let dirs = directories::BaseDirs::new().expect("native user profile");
        let home = dirs.home_dir().to_str().unwrap();
        let input = format!(
            "path={home}/project token=abc123&next=1 Authorization: Bearer local-secret \\\n+             {{\"api_key\":\"sk-live-secret\"}} github_pat_abcdef ghp_123 xoxb-token"
        );
        let scrubbed = scrub_diagnostic_text(&input);
        assert!(scrubbed.contains("path=<home>/project"));
        assert!(scrubbed.contains("token=<redacted>&next=1"));
        assert!(scrubbed.contains("Bearer <redacted>"));
        assert!(!scrubbed.contains("abc123"));
        assert!(!scrubbed.contains("local-secret"));
        assert!(!scrubbed.contains("sk-live-secret"));
        assert!(!scrubbed.contains("github_pat_abcdef"));
        assert!(!scrubbed.contains("ghp_123"));
        assert!(!scrubbed.contains("xoxb-token"));
    }

    #[test]
    fn diagnostics_scrub_native_forward_and_json_escaped_windows_home_paths() {
        let scrubbed = redact_home_path(
            r"native=C:\Users\Alice\project forward=C:/Users/Alice/project json=C:\\Users\\Alice\\project",
            r"C:\Users\Alice",
        );
        assert_eq!(
            scrubbed,
            r"native=<home>\project forward=<home>/project json=<home>\\project"
        );
    }

    #[test]
    fn local_logs_are_private_scrubbed_rotated_and_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let logs = directory.path().join("logs");
        let writer = DiagnosticLogWriter::new(logs.clone(), 96, 2).unwrap();
        for index in 0..12 {
            let mut event = writer.make_writer();
            writeln!(
                event,
                "event={index} token=secret-{index} path=/tmp/{}",
                "x".repeat(28)
            )
            .unwrap();
        }
        let mut files = std::fs::read_dir(&logs)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        files.sort();
        assert!(files.len() <= 3, "current log plus two archives only");
        let combined = files
            .iter()
            .map(|path| std::fs::read_to_string(path).unwrap())
            .collect::<String>();
        assert!(combined.contains("token=<redacted>"));
        assert!(!combined.contains("secret-"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&logs).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(files.iter().all(|path| {
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777 == 0o600
            }));
        }
    }

    #[test]
    fn diagnostic_bundle_is_atomic_bounded_and_scrubbed() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("chro.log");
        std::fs::write(
            &source,
            format!(
                "old line\n{}\nAuthorization: Bearer leaked-token\n",
                "x".repeat((EXPORT_BYTES_PER_FILE + 100) as usize),
            ),
        )
        .unwrap();
        let destination = directory.path().join("bundle.txt");
        export_diagnostic_bundle_from(
            &destination,
            &[source],
            r#"{"path":"/Users/alice/project","token":"secret-summary"}"#,
        )
        .unwrap();
        let bundle = std::fs::read_to_string(&destination).unwrap();
        assert!(bundle.contains("Chro diagnostics bundle v1"));
        assert!(bundle.contains("runtime-summary.json"));
        assert!(!bundle.contains("secret-summary"));
        assert!(bundle.contains("Bearer <redacted>"));
        assert!(!bundle.contains("leaked-token"));
        assert!(bundle.len() < EXPORT_BYTES_PER_FILE as usize + 2_048);
        assert!(!std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(destination).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
