#![cfg(unix)]
use std::path::Path;
use tokio::io::{AsyncBufReadExt, BufReader};

// Run Bash directly. On Linux, exec of a newly written script can fail with
// ETXTBSY while another test's forked child still holds the writable fd.
pub fn bash_command(dir: &Path, name: &str, script: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, script).unwrap();
    shlex::try_join(["bash", path.to_str().expect("UTF-8 script path")]).unwrap()
}

pub async fn drain(stdout: impl tokio::io::AsyncRead + Unpin) -> Vec<String> {
    let mut reader = BufReader::new(stdout).lines();
    let mut lines = Vec::new();
    while let Some(line) = reader.next_line().await.expect("read stdout") {
        lines.push(line);
    }
    lines
}
