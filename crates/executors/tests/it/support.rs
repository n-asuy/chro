#![cfg(unix)]
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, BufReader};

pub fn write_script(dir: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}
pub fn shell_quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}
pub async fn drain(stdout: impl tokio::io::AsyncRead + Unpin) -> Vec<String> {
    let mut reader = BufReader::new(stdout).lines();
    let mut lines = Vec::new();
    while let Some(line) = reader.next_line().await.expect("read stdout") {
        lines.push(line);
    }
    lines
}
