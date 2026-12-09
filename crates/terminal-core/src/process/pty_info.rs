//! Metadata about a running terminal's process and window size.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct PtyInfo {
    pub pid: Option<u32>,
    pub cwd: PathBuf,
    pub cols: u16,
    pub rows: u16,
}

impl PtyInfo {
    /// Metadata for a process that has not started yet, at `cols` x `rows`
    /// (each at least one cell).
    pub fn new(cwd: PathBuf, cols: u16, rows: u16) -> Self {
        Self {
            pid: None,
            cwd,
            cols: cols.max(1),
            rows: rows.max(1),
        }
    }

    pub fn size(&self) -> portable_pty::PtySize {
        portable_pty::PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}
