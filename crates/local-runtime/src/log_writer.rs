use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;

use log_types::LogEntry;
use regex::Regex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use uuid::Uuid;

/// Hard cap on the bytes of raw execution output persisted per run.
///
/// We never persist the normalized `LogEntry::JsonPatch` snapshots: they are
/// reconstructed on read from the raw protocol via the executor's
/// `replay_log_entries`, and persisting every cumulative snapshot caused an
/// O(n^2) on-disk explosion (single runs reached tens of GB). What remains on
/// disk is the raw provider protocol, which is O(n) in the agent's output. This
/// cap bounds pathological runs (e.g. a command dumping hundreds of MB) so a
/// single run can never exhaust memory or freeze the UI on read.
///
/// The last quarter of the cap is a tail reserve (see [`ExecutionLogWriter`]):
/// a run's final answer arrives last, so the budget must never be spent before
/// the run ends.
pub const MAX_RUN_LOG_BYTES: u64 = 80 * 1024 * 1024;

/// Room kept below the hard cap for the truncation marker itself.
const MARKER_HEADROOM_BYTES: u64 = 1024;

/// File-based JSONL log writer for task run execution logs.
///
/// Writes log entries as newline-delimited JSON to disk. These invariants keep
/// the file bounded and safe at rest:
/// 1. `JsonPatch` entries are dropped (dead weight — reconstructed on read).
/// 2. Base64 media payloads (screenshots the agent reads) are replaced with a
///    size marker; no renderer displays them and they dominate image-heavy runs.
/// 3. Bulk `Stdout`/`Stderr` output is bounded by `max_bytes` in two stages.
///    Up to the bulk budget (three quarters) every line is kept. Past it, only
///    lines of at most `max_bytes / 1024` are kept, so oversized tool results
///    and cumulative snapshots stop while the small lines that end a run (the
///    final answer, the result record) still land. At `max_bytes` all bulk
///    output stops.
/// 4. Known secret material is redacted before it touches disk.
pub struct ExecutionLogWriter {
    file: BufWriter<tokio::fs::File>,
    max_bytes: u64,
    bytes_written: u64,
    eliding: bool,
    truncated: bool,
}

impl ExecutionLogWriter {
    pub async fn new(logs_dir: &Path, task_run_id: Uuid) -> std::io::Result<Self> {
        Self::with_limit(logs_dir, task_run_id, MAX_RUN_LOG_BYTES).await
    }

    /// Construct a writer with an explicit byte cap (used by tests).
    pub async fn with_limit(
        logs_dir: &Path,
        task_run_id: Uuid,
        max_bytes: u64,
    ) -> std::io::Result<Self> {
        let dir = logs_dir.join("runs");
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(format!("{}.jsonl", task_run_id));
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await?;
        // Seed the byte budget from any pre-existing content so the cap holds
        // across re-opens (a non-active follow-up append creates a fresh writer
        // against the same file).
        let bytes_written = file.metadata().await.map(|m| m.len()).unwrap_or(0);
        let mut writer = Self {
            file: BufWriter::new(file),
            max_bytes,
            bytes_written,
            eliding: false,
            truncated: false,
        };
        writer.eliding = bytes_written >= writer.bulk_budget();
        writer.truncated = bytes_written >= writer.hard_limit();
        Ok(writer)
    }

    fn bulk_budget(&self) -> u64 {
        self.max_bytes - self.max_bytes / 4
    }

    fn tail_line_max(&self) -> u64 {
        self.max_bytes / 1024
    }

    fn hard_limit(&self) -> u64 {
        self.max_bytes.saturating_sub(MARKER_HEADROOM_BYTES)
    }

    /// Write out everything appended so far. Tokio's file write may still be
    /// pending after `write_all` returns; this completes it, so a reader that
    /// opens the file next sees every entry.
    pub async fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush().await
    }

    /// Append without flushing; [`Self::flush`] makes the entries durable.
    pub async fn append_entry_buffered(&mut self, entry: &LogEntry) -> std::io::Result<()> {
        // Never persist normalized JSON-Patch snapshots. They are pure dead
        // weight on disk (replay reconstructs them from raw `Stdout`) and are
        // the source of the O(n^2) log explosion.
        if matches!(entry, LogEntry::JsonPatch(_)) {
            return Ok(());
        }

        // Only `Stdout`/`Stderr` are unbounded; control/metadata entries
        // (`SessionId`, `UserPrompt`, `Finished`, ...) are tiny and always pass
        // so session tracking and finalization keep working past the cap.
        let is_bulk = matches!(entry, LogEntry::Stdout(_) | LogEntry::Stderr(_));
        if self.truncated && is_bulk {
            return Ok(());
        }

        let line = serialize_entry(entry)?;
        let len = line.len() as u64;

        if is_bulk && self.bytes_written + len > self.hard_limit() {
            self.truncated = true;
            let marker = LogEntry::Stderr(format!(
                "[chro] execution log truncated: exceeded {} bytes of raw output for this run",
                self.max_bytes
            ));
            return self.write_line(&serialize_entry(&marker)?).await;
        }

        if is_bulk && self.bytes_written + len > self.bulk_budget() && len > self.tail_line_max() {
            if !self.eliding {
                self.eliding = true;
                let marker = LogEntry::Stderr(format!(
                    "[chro] execution log over budget: lines larger than {} bytes are no longer persisted for this run",
                    self.tail_line_max()
                ));
                self.write_line(&serialize_entry(&marker)?).await?;
            }
            return Ok(());
        }

        self.write_line(&line).await
    }

    async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.file.write_all(line.as_bytes()).await?;
        self.bytes_written += line.len() as u64;
        Ok(())
    }

    pub async fn append_entries(&mut self, entries: &[LogEntry]) -> std::io::Result<()> {
        for entry in entries {
            self.append_entry_buffered(entry).await?;
        }
        self.file.flush().await
    }
}

/// Serialize a single entry to a JSONL line, eliding media and redacting
/// secrets in bulk output.
fn serialize_entry(entry: &LogEntry) -> std::io::Result<String> {
    let redacted;
    let to_write = match entry {
        LogEntry::Stdout(s) => {
            redacted = LogEntry::Stdout(redact_secrets(&elide_base64_media(s)).into_owned());
            &redacted
        }
        LogEntry::Stderr(s) => {
            redacted = LogEntry::Stderr(redact_secrets(s).into_owned());
            &redacted
        }
        other => other,
    };
    to_write
        .to_json_line()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Resolve the JSONL log file path for a task run.
pub fn log_file_path(logs_dir: &Path, task_run_id: Uuid) -> PathBuf {
    logs_dir.join("runs").join(format!("{}.jsonl", task_run_id))
}

/// Read log entries from the JSONL file for a task run.
///
/// Returns an empty vec if the file does not exist. The file is streamed line by
/// line (never loaded whole into memory) and:
/// - persisted `JsonPatch` lines are skipped without parsing — legacy files
///   written before the persistence fix contain huge cumulative json_patch
///   lines that are dead weight (replay rebuilds patches from raw `Stdout`);
/// - retained output is capped at [`MAX_RUN_LOG_BYTES`] so a legacy multi-GB
///   file can no longer OOM the process;
/// - secrets in `Stdout`/`Stderr` are redacted (covers legacy unredacted files).
pub async fn read_log_entries(
    logs_dir: &Path,
    task_run_id: Uuid,
) -> std::io::Result<Vec<LogEntry>> {
    read_log_entries_with_limit(logs_dir, task_run_id, MAX_RUN_LOG_BYTES).await
}

pub async fn read_log_entries_with_limit(
    logs_dir: &Path,
    task_run_id: Uuid,
    max_bytes: u64,
) -> std::io::Result<Vec<LogEntry>> {
    let path = log_file_path(logs_dir, task_run_id);
    let cancellation = ReplayReadCancellation(Arc::new(AtomicBool::new(false)));
    let cancelled = cancellation.0.clone();
    let queued_at = std::time::Instant::now();
    // One bounded blocking operation owns the file and parses/redacts its
    // records. Async file reads otherwise re-enter the blocking pool for each
    // small buffer and run JSON parsing on the shared async workers.
    let result = tokio::task::spawn_blocking(move || {
        let queue_wait_ms = queued_at.elapsed().as_secs_f64() * 1000.0;
        let started = std::time::Instant::now();
        let result = read_log_entries_file(&path, max_bytes, &cancelled);
        crate::perf::record_event(
            "persisted_log_read",
            serde_json::json!({
                "task_run_id": task_run_id,
                "queue_wait_ms": queue_wait_ms,
                "work_ms": started.elapsed().as_secs_f64() * 1000.0,
                "rows": result.as_ref().map(Vec::len).ok(),
                "ok": result.is_ok(),
            }),
        );
        result
    })
    .await
    .map_err(std::io::Error::other)?;
    drop(cancellation);
    result
}

struct ReplayReadCancellation(Arc<AtomicBool>);

impl Drop for ReplayReadCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn read_log_entries_file(
    path: &Path,
    max_bytes: u64,
    cancelled: &AtomicBool,
) -> std::io::Result<Vec<LogEntry>> {
    use std::io::BufRead as _;
    if cancelled.load(Ordering::Relaxed) {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };

    let mut reader = std::io::BufReader::new(file);
    let mut entries = Vec::new();
    let mut retained_bytes: u64 = 0;
    let mut line = String::new();

    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip persisted JSON-Patch lines by prefix, without parsing — avoids
        // allocating multi-MB values from legacy files just to discard them.
        if is_json_patch_line(trimmed) {
            continue;
        }

        let entry = LogEntry::from_json_line(trimmed)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let entry = match entry {
            LogEntry::JsonPatch(_) => continue,
            LogEntry::Stdout(s) => LogEntry::Stdout(redact_secrets_owned(s)),
            LogEntry::Stderr(s) => LogEntry::Stderr(redact_secrets_owned(s)),
            other => other,
        };

        retained_bytes += n as u64;
        entries.push(entry);

        if retained_bytes > max_bytes {
            entries.push(LogEntry::Stderr(
                "[chro] execution log truncated on read: exceeded byte cap".to_string(),
            ));
            break;
        }
    }

    Ok(entries)
}

/// Detect a serialized `LogEntry::JsonPatch` line by prefix. `LogEntry` uses
/// `#[serde(tag = "type", content = "payload")]`, so the tag is always emitted
/// first as compact JSON.
fn is_json_patch_line(line: &str) -> bool {
    line.starts_with(r#"{"type":"json_patch""#)
}

/// Replace the payload of every base64 media source (`{"type":"base64",
/// "data":...}`, the shape providers use for image blocks) in a protocol line
/// with a size marker. Lines without such a source are returned untouched, so
/// only media lines pay for a JSON round-trip.
fn elide_base64_media(line: &str) -> Cow<'_, str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r#""type"\s*:\s*"base64""#).expect("valid base64-media regex"));
    if !re.is_match(line) {
        return Cow::Borrowed(line);
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(line) else {
        return Cow::Borrowed(line);
    };
    if elide_base64_sources(&mut value) {
        Cow::Owned(value.to_string())
    } else {
        Cow::Borrowed(line)
    }
}

fn elide_base64_sources(value: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let mut changed = false;
            if map.get("type").and_then(Value::as_str) == Some("base64") {
                if let Some(Value::String(data)) = map.get_mut("data") {
                    *data = format!("[chro: omitted {} bytes of base64 media]", data.len());
                    changed = true;
                }
            }
            for child in map.values_mut() {
                changed |= elide_base64_sources(child);
            }
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |changed, item| elide_base64_sources(item) | changed),
        _ => false,
    }
}

/// Redact known secret material (auth tokens, API keys, bearer credentials)
/// from a protocol line before it is persisted or returned. These lines are
/// skipped during normalized replay, so redaction has no effect on the rendered
/// conversation — it only prevents secrets from sitting in plaintext on disk or
/// leaking into transcripts/CLI output.
fn redact_secrets(s: &str) -> Cow<'_, str> {
    /// JSON keys whose string values are secret.
    const SECRET_KEYS: [&str; 8] = [
        "authToken",
        "access_token",
        "refresh_token",
        "id_token",
        "api_key",
        "apiKey",
        "client_secret",
        "secret_key",
    ];
    static RE: OnceLock<Regex> = OnceLock::new();
    // Every match contains a key verbatim, and almost no line contains one.
    // Checking for the keys first skips the regex, whose search otherwise
    // starts at every `"` of every JSON line.
    if !SECRET_KEYS.iter().any(|key| s.contains(key)) {
        return Cow::Borrowed(s);
    }
    let re = RE.get_or_init(|| {
        Regex::new(&format!(
            r#"("(?:{})"\s*:\s*")[^"]*(")"#,
            SECRET_KEYS.join("|")
        ))
        .expect("valid secret-redaction regex")
    });
    re.replace_all(s, "${1}[REDACTED]${2}")
}

/// [`redact_secrets`] for an owned line: returns it as-is when nothing
/// matched instead of copying it.
fn redact_secrets_owned(s: String) -> String {
    match redact_secrets(&s) {
        Cow::Borrowed(_) => s,
        Cow::Owned(redacted) => redacted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persisted_replay_read_has_a_bounded_wakeup_count() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let output = "fixed output ".repeat(2_731);
        let mut serialized = String::new();
        for _ in 0..256 {
            serialized.push_str(&LogEntry::Stdout(output.clone()).to_json_line().unwrap());
            serialized.push('\n');
        }
        serialized.push_str(&LogEntry::Finished.to_json_line().unwrap());
        serialized.push('\n');
        let path = log_file_path(dir.path(), run_id);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, serialized).await.unwrap();
        let mut read = Box::pin(read_log_entries(dir.path(), run_id));
        let mut polls = 0;
        let entries = std::future::poll_fn(|cx| {
            polls += 1;
            std::future::Future::poll(read.as_mut(), cx)
        })
        .await
        .unwrap();
        println!("persisted_replay rows=257 read_future_polls={polls}");
        assert_eq!(entries.len(), 257);
        assert_eq!(entries[0], LogEntry::Stdout(output));
        assert!(matches!(entries.last(), Some(LogEntry::Finished)));
        assert!(
            polls <= 8,
            "one persisted replay must wake at most 8 times, got {polls}"
        );
    }

    #[tokio::test]
    async fn write_and_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();

        let entries = vec![
            LogEntry::Stdout("hello".into()),
            LogEntry::Stderr("err".into()),
            LogEntry::Finished,
        ];

        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer.append_entries(&entries).await.unwrap();
        }

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        assert_eq!(read_back.len(), 3);
        assert_eq!(read_back[0], LogEntry::Stdout("hello".into()));
        assert!(matches!(read_back[2], LogEntry::Finished));
    }

    #[tokio::test]
    async fn read_missing_file_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        let entries = read_log_entries(dir.path(), Uuid::new_v4()).await.unwrap();
        assert!(entries.is_empty());
    }

    #[tokio::test]
    async fn append_is_additive() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();

        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Stdout("first".into())))
                .await
                .unwrap();
        }
        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Stdout("second".into())))
                .await
                .unwrap();
        }

        let entries = read_log_entries(dir.path(), run_id).await.unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[tokio::test]
    async fn json_patch_entries_are_not_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();

        let entries = vec![
            LogEntry::Stdout("before".into()),
            LogEntry::JsonPatch(serde_json::json!([
                {"op": "add", "path": "/entries/0", "value": {"type": "STDOUT", "content": "x"}}
            ])),
            LogEntry::Stdout("after".into()),
        ];

        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer.append_entries(&entries).await.unwrap();
        }

        // The on-disk file must not contain any json_patch payload.
        let raw = tokio::fs::read_to_string(log_file_path(dir.path(), run_id))
            .await
            .unwrap();
        assert!(
            !raw.contains("json_patch"),
            "json_patch must not be persisted, got: {raw}"
        );

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        assert_eq!(
            read_back,
            vec![
                LogEntry::Stdout("before".into()),
                LogEntry::Stdout("after".into()),
            ]
        );
    }

    #[tokio::test]
    async fn legacy_json_patch_lines_are_skipped_on_read() {
        // Simulate a legacy file written before the persistence fix: it mixes
        // huge cumulative json_patch lines with the raw stdout source of truth.
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let runs = dir.path().join("runs");
        tokio::fs::create_dir_all(&runs).await.unwrap();
        let path = runs.join(format!("{run_id}.jsonl"));

        let big_patch = LogEntry::JsonPatch(serde_json::json!([
            {"op": "replace", "path": "/entries/0",
             "value": {"type": "STDOUT", "content": "A".repeat(2_000_000)}}
        ]))
        .to_json_line()
        .unwrap();
        let mut contents = String::new();
        contents.push_str(&LogEntry::Stdout("real".into()).to_json_line().unwrap());
        contents.push_str(&big_patch);
        contents.push_str(&LogEntry::Finished.to_json_line().unwrap());
        tokio::fs::write(&path, contents).await.unwrap();

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        assert_eq!(
            read_back,
            vec![LogEntry::Stdout("real".into()), LogEntry::Finished]
        );
    }

    #[test]
    fn every_secret_key_is_redacted() {
        for key in [
            "authToken",
            "access_token",
            "refresh_token",
            "id_token",
            "api_key",
            "apiKey",
            "client_secret",
            "secret_key",
        ] {
            let line = format!(r#"{{"{key}" : "s3cr3t", "other": "kept"}}"#);

            let redacted = redact_secrets(&line);

            assert_eq!(
                redacted,
                format!(r#"{{"{key}" : "[REDACTED]", "other": "kept"}}"#),
                "{key}"
            );
        }
    }

    #[test]
    fn lines_without_secrets_are_not_copied() {
        let line = r#"{"method":"item/commandExecution/outputDelta","params":{"delta":"ok"}}"#;

        assert!(matches!(redact_secrets(line), Cow::Borrowed(_)));
    }

    #[tokio::test]
    async fn secrets_are_redacted_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();

        let secret_line =
            r#"{"id":2,"result":{"authMethod":"chatgpt","authToken":"eyJhbGciaSECRET"}}"#;
        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Stdout(secret_line.into())))
                .await
                .unwrap();
        }

        let raw = tokio::fs::read_to_string(log_file_path(dir.path(), run_id))
            .await
            .unwrap();
        assert!(!raw.contains("eyJhbGciaSECRET"), "token must be redacted");
        assert!(raw.contains("[REDACTED]"), "redaction marker expected");
    }

    #[tokio::test]
    async fn bulk_output_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let cap: u64 = 64 * 1024; // small cap for the test

        {
            let mut writer = ExecutionLogWriter::with_limit(dir.path(), run_id, cap)
                .await
                .unwrap();
            // Write well past the cap in lines small enough to pass the tail
            // reserve (e.g. a command streaming output deltas).
            for _ in 0..8192 {
                writer
                    .append_entries(std::slice::from_ref(&LogEntry::Stdout("X".repeat(16))))
                    .await
                    .unwrap();
            }
            // Control entries still pass after truncation.
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Finished))
                .await
                .unwrap();
        }

        let size = tokio::fs::metadata(log_file_path(dir.path(), run_id))
            .await
            .unwrap()
            .len();
        assert!(size <= cap, "file should be bounded, got {size}");

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        assert!(
            read_back
                .iter()
                .any(|e| matches!(e, LogEntry::Stderr(s) if s.contains("truncated"))),
            "a truncation marker should be present"
        );
        assert!(
            read_back.iter().any(|e| matches!(e, LogEntry::Finished)),
            "control entries must survive truncation"
        );
    }

    fn image_tool_result_line(data: &str) -> String {
        serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": [{
                "tool_use_id": "toolu_1",
                "type": "tool_result",
                "content": [{
                    "type": "image",
                    "source": {"type": "base64", "media_type": "image/png", "data": data}
                }]
            }]},
            "session_id": "s1"
        })
        .to_string()
    }

    #[tokio::test]
    async fn base64_media_payloads_are_not_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let data = "iVBORw0KGgo".repeat(30_000);

        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Stdout(
                    image_tool_result_line(&data),
                )))
                .await
                .unwrap();
        }

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        let [LogEntry::Stdout(line)] = read_back.as_slice() else {
            panic!("expected one stdout entry, got {read_back:?}");
        };
        assert!(!line.contains("iVBORw0KGgo"), "media bytes must be elided");
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        let block = &value["message"]["content"][0];
        assert_eq!(block["tool_use_id"], "toolu_1");
        let source = &block["content"][0]["source"];
        assert_eq!(source["type"], "base64");
        assert_eq!(source["media_type"], "image/png");
        assert_eq!(
            source["data"],
            format!("[chro: omitted {} bytes of base64 media]", data.len())
        );
    }

    #[tokio::test]
    async fn lines_without_media_are_persisted_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        // Key order and spacing must survive: only media lines are rewritten.
        let line =
            r#"{"type":"assistant", "message":{"content":[{"type":"text","text":"type base64"}]}}"#;

        {
            let mut writer = ExecutionLogWriter::new(dir.path(), run_id).await.unwrap();
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Stdout(line.into())))
                .await
                .unwrap();
        }

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        assert_eq!(read_back, vec![LogEntry::Stdout(line.into())]);
    }

    #[tokio::test]
    async fn small_lines_survive_past_the_bulk_budget() {
        // The tail of a run (the agent's final answer) matters most. Once the
        // bulk budget is spent, oversized lines are dropped but small protocol
        // lines keep being persisted so the conversation still ends where the
        // run ended.
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let cap: u64 = 1024 * 1024;

        {
            let mut writer = ExecutionLogWriter::with_limit(dir.path(), run_id, cap)
                .await
                .unwrap();
            for _ in 0..64 {
                writer
                    .append_entries(std::slice::from_ref(&LogEntry::Stdout(
                        "X".repeat(32 * 1024),
                    )))
                    .await
                    .unwrap();
            }
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Stdout(
                    r#"{"type":"result","result":"done"}"#.into(),
                )))
                .await
                .unwrap();
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Finished))
                .await
                .unwrap();
        }

        let read_back = read_log_entries(dir.path(), run_id).await.unwrap();
        let tail: Vec<_> = read_back.iter().rev().take(2).collect();
        assert_eq!(
            tail,
            vec![
                &LogEntry::Finished,
                &LogEntry::Stdout(r#"{"type":"result","result":"done"}"#.into()),
            ]
        );
        let elision_markers = read_back
            .iter()
            .filter(|e| matches!(e, LogEntry::Stderr(s) if s.contains("over budget")))
            .count();
        assert_eq!(elision_markers, 1, "the elision marker is written once");
        let size = tokio::fs::metadata(log_file_path(dir.path(), run_id))
            .await
            .unwrap()
            .len();
        assert!(size <= cap + 1024, "file must stay bounded, got {size}");
    }

    #[tokio::test]
    async fn reader_returns_everything_the_writer_kept() {
        let dir = tempfile::tempdir().unwrap();
        let run_id = Uuid::new_v4();
        let cap: u64 = 1024 * 1024;
        let line = "Y".repeat(512);

        {
            let mut writer = ExecutionLogWriter::with_limit(dir.path(), run_id, cap)
                .await
                .unwrap();
            for _ in 0..4096 {
                writer
                    .append_entries(std::slice::from_ref(&LogEntry::Stdout(line.clone())))
                    .await
                    .unwrap();
            }
            writer
                .append_entries(std::slice::from_ref(&LogEntry::Finished))
                .await
                .unwrap();
        }

        let read_back = read_log_entries_with_limit(dir.path(), run_id, cap)
            .await
            .unwrap();
        assert!(
            !read_back
                .iter()
                .any(|e| matches!(e, LogEntry::Stderr(s) if s.contains("on read"))),
            "a file within the writer's cap must not be truncated on read"
        );
        assert!(matches!(read_back.last(), Some(LogEntry::Finished)));
    }
}

/// A bounded incremental transport read. The byte cursor advances only over
/// complete JSONL records, so a concurrently written tail is retried intact.
pub async fn read_log_page(
    logs_dir: &Path,
    run_id: Uuid,
    cursor: u64,
) -> std::io::Result<(Vec<LogEntry>, u64, bool)> {
    use tokio::io::{AsyncSeekExt, SeekFrom};
    let file = match tokio::fs::File::open(log_file_path(logs_dir, run_id)).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((vec![], cursor, true))
        }
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(cursor)).await?;
    let mut entries = vec![];
    let mut next = cursor;
    let mut line = String::new();
    for _ in 0..512 {
        line.clear();
        let size = reader.read_line(&mut line).await?;
        if size == 0 || !line.ends_with('\n') {
            break;
        }
        next += size as u64;
        entries.push(
            LogEntry::from_json_line(line.trim())
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?,
        );
        if next - cursor >= 1024 * 1024 {
            break;
        }
    }
    let caught_up = next >= reader.get_ref().metadata().await?.len();
    Ok((entries, next, caught_up))
}

#[cfg(test)]
mod cloud_page_tests {
    use super::*;
    #[tokio::test]
    async fn transport_cursor_never_consumes_a_partial_record() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        tokio::fs::create_dir_all(root.path().join("runs"))
            .await
            .unwrap();
        let path = log_file_path(root.path(), id);
        let first = LogEntry::Stdout("one".into()).to_json_line().unwrap();
        let second = LogEntry::Stdout("two".into()).to_json_line().unwrap();
        tokio::fs::write(&path, format!("{first}{}", &second[..5]))
            .await
            .unwrap();
        let (page, cursor, caught_up) = read_log_page(root.path(), id, 0).await.unwrap();
        assert_eq!(page, vec![LogEntry::Stdout("one".into())]);
        assert_eq!(cursor, first.len() as u64);
        assert!(!caught_up);
        tokio::fs::write(&path, format!("{first}{second}"))
            .await
            .unwrap();
        let (page, _, caught_up) = read_log_page(root.path(), id, cursor).await.unwrap();
        assert_eq!(page, vec![LogEntry::Stdout("two".into())]);
        assert!(caught_up);
    }
}

/// How text an agent wrote can appear in a run's log: as written, and inside
/// one or two levels of JSON strings (the agent CLI's protocol line, then the
/// log entry that stores it).
fn logged_forms(text: &str) -> Vec<String> {
    let mut forms = vec![text.to_string()];
    let mut current = text.to_string();
    for _ in 0..2 {
        let quoted = serde_json::to_string(&current).unwrap_or_default();
        current = quoted[1..quoted.len().saturating_sub(1)].to_string();
        if !forms.contains(&current) {
            forms.push(current.clone());
        }
    }
    forms
}

/// Whether any of the runs' logs holds any of `texts`, in any form the log
/// stores it in. Logs are read in chunks, newest run first (callers pass them
/// in that order), and the search stops at the first hit.
pub async fn logs_mention(
    logs_dir: &Path,
    run_ids: &[Uuid],
    texts: &[&str],
) -> std::io::Result<bool> {
    use tokio::io::AsyncReadExt;
    const CHUNK: usize = 1024 * 1024;
    let forms: Vec<String> = texts
        .iter()
        .filter(|text| !text.is_empty())
        .flat_map(|text| logged_forms(text))
        .collect();
    let Some(longest) = forms.iter().map(String::len).max() else {
        return Ok(false);
    };
    let pattern = forms
        .iter()
        .map(|form| regex::escape(form))
        .collect::<Vec<_>>()
        .join("|");
    let finder = regex::bytes::Regex::new(&pattern)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    for run_id in run_ids {
        let mut file = match tokio::fs::File::open(log_file_path(logs_dir, *run_id)).await {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        // The window keeps the last `longest - 1` bytes of the previous chunk,
        // so a mention split across two reads is still whole in one window.
        let mut window: Vec<u8> = Vec::with_capacity(CHUNK + longest);
        let mut chunk = vec![0u8; CHUNK];
        loop {
            let read = file.read(&mut chunk).await?;
            if read == 0 {
                break;
            }
            window.extend_from_slice(&chunk[..read]);
            if finder.is_match(&window) {
                return Ok(true);
            }
            let keep = window.len().min(longest - 1);
            window.drain(..window.len() - keep);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod mention_tests {
    use super::*;

    async fn log(root: &Path, entries: &[LogEntry]) -> Uuid {
        let id = Uuid::new_v4();
        let mut writer = ExecutionLogWriter::new(root, id).await.unwrap();
        writer.append_entries(entries).await.unwrap();
        id
    }

    /// A reply line as an agent CLI prints it: the text inside a JSON string.
    fn reply(text: &str) -> LogEntry {
        LogEntry::Stdout(serde_json::json!({"type": "assistant", "text": text}).to_string())
    }

    #[tokio::test]
    async fn a_path_a_reply_names_is_found_in_any_run() {
        let root = tempfile::tempdir().unwrap();
        let older = log(root.path(), &[reply("![shot](/tmp/shot.png)")]).await;
        let newer = log(root.path(), &[reply("nothing here")]).await;
        assert!(
            logs_mention(root.path(), &[newer, older], &["/tmp/shot.png"])
                .await
                .unwrap()
        );
        assert!(
            !logs_mention(root.path(), &[newer, older], &["/tmp/other.png"])
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn escaped_characters_match_as_the_log_stores_them() {
        let root = tempfile::tempdir().unwrap();
        let path = r#"C:\Users\me\"quoted" shot.png"#;
        let id = log(root.path(), &[reply(&format!("see {path}"))]).await;
        assert!(logs_mention(root.path(), &[id], &[path]).await.unwrap());
    }

    #[tokio::test]
    async fn a_mention_split_between_two_reads_is_found() {
        let root = tempfile::tempdir().unwrap();
        // Puts the path across the first 1 MiB boundary of the file: measure
        // where the entry's framing puts the text, then pad to the boundary.
        let path = "/var/folders/xy/screenshot-at-the-boundary.png";
        let offset_of = |raw: &[u8]| {
            raw.windows(path.len())
                .position(|w| w == path.as_bytes())
                .unwrap()
        };
        let probe = log(root.path(), &[reply(path)]).await;
        let framing = offset_of(
            &tokio::fs::read(log_file_path(root.path(), probe))
                .await
                .unwrap(),
        );
        let padding = "x".repeat(1024 * 1024 - 20 - framing);
        let id = log(root.path(), &[reply(&format!("{padding}{path}"))]).await;
        let at = offset_of(
            &tokio::fs::read(log_file_path(root.path(), id))
                .await
                .unwrap(),
        );
        assert!(at < 1024 * 1024 && at + path.len() > 1024 * 1024, "at {at}");
        assert!(logs_mention(root.path(), &[id], &[path]).await.unwrap());
    }

    #[tokio::test]
    async fn missing_logs_and_empty_texts_mention_nothing() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            !logs_mention(root.path(), &[Uuid::new_v4()], &["/tmp/a.png"])
                .await
                .unwrap()
        );
        let id = log(root.path(), &[reply("anything")]).await;
        assert!(!logs_mention(root.path(), &[id], &[""]).await.unwrap());
    }
}
