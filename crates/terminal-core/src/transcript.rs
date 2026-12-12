//! Bounded, crash-tolerant terminal transcript persistence.
//!
//! A PTY process cannot be resurrected after the desktop process exits.  We
//! instead retain a bounded stream of bytes emitted by the terminal, replay it
//! into the VT model, and then attach a fresh shell at the persisted working
//! directory.  The on-disk format is deliberately small and self-validating;
//! corrupt or future snapshots are ignored by callers without affecting PTY
//! startup.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::{future::Future, pin::Pin};

use crate::TerminalModel;

const MAGIC: &[u8; 8] = b"CHROTRM\0";
const VERSION: u16 = 1;
const HEADER_LEN: usize = MAGIC.len() + 2 + 2 + 2 + 4;

/// Four MiB keeps lengthy sessions useful without allowing restored terminal
/// tabs to grow application memory or the data directory without bound.
pub const DEFAULT_MAX_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;

/// Completion of a host-owned persistence operation. Dispatch happens at call
/// time, so dropping a checkpoint future never cancels its write.
pub type TranscriptFuture<T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send>>;

/// The host owns all transcript I/O, ordering and shutdown durability. Views
/// only restore transcript values and emit new values or explicit discards.
pub trait TranscriptStore: Send + Sync {
    fn load(&self, path: PathBuf) -> TranscriptFuture<TerminalTranscript>;
    fn checkpoint(&self, path: PathBuf, transcript: TerminalTranscript) -> TranscriptFuture<()>;
    fn discard(&self, path: PathBuf) -> TranscriptFuture<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalTranscript {
    columns: u16,
    rows: u16,
    bytes: VecDeque<u8>,
    max_bytes: usize,
}

impl TerminalTranscript {
    pub fn new(columns: u16, rows: u16, max_bytes: usize) -> Self {
        Self {
            columns: columns.max(1),
            rows: rows.max(1),
            bytes: VecDeque::with_capacity(max_bytes.min(64 * 1024)),
            max_bytes,
        }
    }

    pub fn dimensions(&self) -> (u16, u16) {
        (self.columns, self.rows)
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn resize(&mut self, columns: u16, rows: u16) {
        self.columns = columns.max(1);
        self.rows = rows.max(1);
    }

    pub fn record(&mut self, bytes: &[u8]) {
        if self.max_bytes == 0 || bytes.is_empty() {
            return;
        }
        if bytes.len() >= self.max_bytes {
            self.bytes.clear();
            self.bytes
                .extend(bytes[bytes.len() - self.max_bytes..].iter().copied());
            return;
        }
        self.bytes.extend(bytes.iter().copied());
        let excess = self.bytes.len().saturating_sub(self.max_bytes);
        self.bytes.drain(..excess);
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
    }

    /// Reconstruct the retained terminal contents, then move to a fresh line
    /// for output from the newly attached shell. `vte::Parser` preserves state
    /// across the two deque slices, including split UTF-8 and CSI sequences.
    pub fn restore_model(&self, max_scrollback: usize) -> TerminalModel {
        let mut model = TerminalModel::new(
            usize::from(self.columns),
            usize::from(self.rows),
            max_scrollback,
        );
        // Start from a known terminal state in case the bounded stream begins
        // in the middle of a styled command's output.
        model.advance(b"\x1b[0m\x1b[2J\x1b[H");
        let (first, second) = self.bytes.as_slices();
        model.advance(first);
        model.advance(second);
        if !self.bytes.is_empty() {
            model.advance(b"\x1b[0m\r\n");
        }
        model.scroll_to_bottom();
        model
    }

    pub fn load(path: &Path, max_bytes: usize) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let maximum_file_len = HEADER_LEN.saturating_add(max_bytes) as u64;
        if file_len > maximum_file_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "terminal snapshot exceeds the configured memory limit",
            ));
        }
        let mut encoded = Vec::with_capacity(file_len as usize);
        file.read_to_end(&mut encoded)?;
        Self::decode(&encoded, max_bytes)
    }

    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("term.tmp");
        let encoded = self.encode()?;
        {
            let mut options = OpenOptions::new();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(&encoded)?;
            file.sync_all()?;
        }
        fs::rename(temporary, path)
    }

    fn encode(&self) -> io::Result<Vec<u8>> {
        let byte_count = u32::try_from(self.bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "terminal transcript is too large to encode",
            )
        })?;
        let mut encoded = Vec::with_capacity(HEADER_LEN + self.bytes.len());
        encoded.extend_from_slice(MAGIC);
        encoded.extend_from_slice(&VERSION.to_le_bytes());
        encoded.extend_from_slice(&self.columns.to_le_bytes());
        encoded.extend_from_slice(&self.rows.to_le_bytes());
        encoded.extend_from_slice(&byte_count.to_le_bytes());
        let (first, second) = self.bytes.as_slices();
        encoded.extend_from_slice(first);
        encoded.extend_from_slice(second);
        Ok(encoded)
    }

    fn decode(encoded: &[u8], max_bytes: usize) -> io::Result<Self> {
        if encoded.len() < HEADER_LEN || &encoded[..MAGIC.len()] != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid terminal snapshot header",
            ));
        }
        let mut cursor = MAGIC.len();
        let version = take_u16(encoded, &mut cursor)?;
        if version != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported terminal snapshot version {version}"),
            ));
        }
        let columns = take_u16(encoded, &mut cursor)?.max(1);
        let rows = take_u16(encoded, &mut cursor)?.max(1);
        let byte_count = take_u32(encoded, &mut cursor)? as usize;
        if byte_count > max_bytes || encoded.len().saturating_sub(cursor) != byte_count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid terminal snapshot length",
            ));
        }
        Ok(Self {
            columns,
            rows,
            bytes: encoded[cursor..].iter().copied().collect(),
            max_bytes,
        })
    }
}

fn take_u16(encoded: &[u8], cursor: &mut usize) -> io::Result<u16> {
    let bytes: [u8; 2] = encoded
        .get(*cursor..cursor.saturating_add(2))
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated terminal snapshot"))?;
    *cursor += 2;
    Ok(u16::from_le_bytes(bytes))
}

fn take_u32(encoded: &[u8], cursor: &mut usize) -> io::Result<u32> {
    let bytes: [u8; 4] = encoded
        .get(*cursor..cursor.saturating_add(4))
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated terminal snapshot"))?;
    *cursor += 4;
    Ok(u32::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_is_strictly_bounded_and_keeps_the_newest_output() {
        let mut transcript = TerminalTranscript::new(80, 24, 8);
        transcript.record(b"older");
        transcript.record(b"-newer");
        assert_eq!(
            transcript.bytes.iter().copied().collect::<Vec<_>>(),
            b"er-newer"
        );

        transcript.record(b"0123456789");
        assert_eq!(
            transcript.bytes.iter().copied().collect::<Vec<_>>(),
            b"23456789"
        );
    }

    #[test]
    fn snapshot_round_trips_dimensions_bytes_and_rejects_corruption() {
        let mut transcript = TerminalTranscript::new(101, 37, 1024);
        transcript.record(b"plain\r\n\x1b[31mred\x1b[0m");
        let encoded = transcript.encode().expect("encode snapshot");
        assert_eq!(
            TerminalTranscript::decode(&encoded, 1024).expect("decode snapshot"),
            transcript
        );
        assert!(TerminalTranscript::decode(b"not-a-snapshot", 1024).is_err());

        let mut oversized = encoded;
        oversized[14..18].copy_from_slice(&2048_u32.to_le_bytes());
        assert!(TerminalTranscript::decode(&oversized, 1024).is_err());
    }

    #[test]
    fn restored_output_remains_searchable_and_leaves_room_for_a_new_shell() {
        let mut transcript = TerminalTranscript::new(20, 3, 1024);
        transcript.record(b"one\r\ntwo\r\n\x1b[32mneedle\x1b[0m");
        let model = transcript.restore_model(100);
        let snapshot = model.snapshot();
        assert_eq!((snapshot.columns, snapshot.rows), (20, 3));
        assert_eq!(model.search("needle", true).len(), 1);
        assert_eq!(snapshot.cursor.row, 2);
        assert_eq!(snapshot.cursor.column, 0);
    }

    #[test]
    fn atomic_file_snapshot_round_trips() {
        let directory =
            std::env::temp_dir().join(format!("chro-terminal-transcript-{}", uuid::Uuid::new_v4()));
        let path = directory.join("session.term");
        let mut transcript = TerminalTranscript::new(80, 24, 1024);
        transcript.record(b"persist me");
        transcript.save_atomic(&path).expect("save snapshot");
        assert_eq!(
            TerminalTranscript::load(&path, 1024).expect("load snapshot"),
            transcript
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::remove_dir_all(directory).expect("remove test directory");
    }
}
