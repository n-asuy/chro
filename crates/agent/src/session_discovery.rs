//! Discover agent sessions already present on disk (so a relaunch reattaches to
//! in-flight work). Kept off the critical path.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DiscoveredSession {
    pub id: String,
    pub root: PathBuf,
}

pub struct SessionDiscovery {
    search_root: PathBuf,
}

impl SessionDiscovery {
    pub fn new(search_root: impl Into<PathBuf>) -> Self {
        Self {
            search_root: search_root.into(),
        }
    }

    /// Scan one level under the search root for session marker directories.
    pub fn discover(&self) -> Vec<DiscoveredSession> {
        scan(&self.search_root).unwrap_or_default()
    }
}

fn scan(root: &Path) -> std::io::Result<Vec<DiscoveredSession>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            out.push(DiscoveredSession {
                id: entry.file_name().to_string_lossy().into_owned(),
                root: entry.path(),
            });
        }
    }
    Ok(out)
}
