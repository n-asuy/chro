//! The speech model on disk: Qwen3-ASR 1.7B (Apache-2.0), a decoder and its
//! audio projector. The source is pinned to a commit and every file to its
//! digest. A file downloads as `<name>.part`, resumes from where it stopped,
//! and takes its name only once its digest matches, so a file under its own
//! name is complete.
//!
//! Models are non-executable GGUF data pinned here to a source commit, size and
//! SHA-256. Download admission verifies that digest; the installed/readiness
//! probe only checks size to avoid hashing 2.5 GB on every status request. Local
//! profile storage is trusted after admission. Native engines execute code and
//! additionally require a signed inventory, a verified held file, matching ABI
//! and the macOS publisher signature on every load (`native-packs`).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SOURCE: &str =
    "https://huggingface.co/ggml-org/Qwen3-ASR-1.7B-GGUF/resolve/3b2c29585c2180452ccb14d3b6b58127f352400d";

/// Free space left for everything else on the disk.
const FREE_MARGIN: u64 = 1 << 30;

#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const DECODER: ModelFile = ModelFile {
    name: "Qwen3-ASR-1.7B-Q8_0.gguf",
    size: 2_165_035_232,
    sha256: "cd5f5ce9d7c9c03ff47d54d7f2726e63a39e61e3001640c5d08b6e4d3aed1e6d",
};

pub const PROJECTOR: ModelFile = ModelFile {
    name: "mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
    size: 355_709_376,
    sha256: "24eaf9a96fa94fe36ed0c1de68d44cccdb3f2229ee614e5b1b5bab951bc37883",
};

/// A set of files in a directory, and where they come from.
#[derive(Debug, Clone)]
pub struct Model {
    dir: PathBuf,
    source: String,
    files: Vec<ModelFile>,
}

/// Content-addressed native engines, isolated from the retired per-release
/// cache. Older applications prune every sibling under `speech-engine`.
pub fn engine_directory(user_data: &Path) -> PathBuf {
    user_data.join("speech-models").join("native-engines")
}

impl Model {
    /// The dictation model under the app's data directory.
    pub fn dictation(user_data: &Path) -> Self {
        Self {
            dir: user_data.join("speech-models").join("qwen3-asr-1.7b-q8"),
            source: SOURCE.into(),
            files: vec![DECODER, PROJECTOR],
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    pub fn installed(&self) -> bool {
        self.files
            .iter()
            .all(|file| size_of(&self.path(file)) == file.size)
    }

    /// Bytes already on disk, finished or not.
    pub fn received_bytes(&self) -> u64 {
        self.files
            .iter()
            .map(|file| match size_of(&self.path(file)) {
                size if size == file.size => size,
                _ => size_of(&self.part(file)).min(file.size),
            })
            .sum()
    }

    /// Download what is missing, reporting the bytes on disk as they grow.
    /// Dropping the future stops it; the next download goes on from there.
    pub async fn download(&self, mut on_progress: impl FnMut(u64)) -> anyhow::Result<()> {
        tokio::fs::create_dir_all(&self.dir).await?;
        let missing = self.total_bytes().saturating_sub(self.received_bytes());
        ensure_room(&self.dir, missing)?;
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            // Lost to another install at the same moment is fine: it is set.
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        // Connecting may not hang forever, nor a stalled transfer; the whole
        // download may take as long as it takes.
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(20))
            .read_timeout(std::time::Duration::from_secs(60))
            .build()?;
        for file in &self.files {
            if size_of(&self.path(file)) != file.size {
                let before: u64 = self.received_bytes() - size_of(&self.part(file)).min(file.size);
                self.fetch(&client, file, |received| on_progress(before + received))
                    .await?;
            }
        }
        Ok(())
    }

    /// Delete the model, finished or not.
    pub fn remove(&self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    fn path(&self, file: &ModelFile) -> PathBuf {
        self.dir.join(file.name)
    }

    fn part(&self, file: &ModelFile) -> PathBuf {
        self.dir.join(format!("{}.part", file.name))
    }

    async fn fetch(
        &self,
        client: &reqwest::Client,
        file: &ModelFile,
        mut on_received: impl FnMut(u64),
    ) -> anyhow::Result<()> {
        let part = self.part(file);
        if size_of(&part) > file.size {
            tokio::fs::remove_file(&part).await?;
        }
        let mut digest = Sha256::new();
        let mut received = digest_of(&part, &mut digest).await?;
        if received < file.size {
            let mut request = client.get(format!("{}/{}", self.source, file.name));
            if received > 0 {
                request = request.header(reqwest::header::RANGE, format!("bytes={received}-"));
            }
            let response = request.send().await?.error_for_status()?;
            // A server that ignores the range sends the file from its start.
            let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            if !resumed {
                digest = Sha256::new();
                received = 0;
            }
            let mut out = tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(resumed)
                .truncate(!resumed)
                .open(&part)
                .await?;
            let mut body = response.bytes_stream();
            while let Some(bytes) = body.next().await {
                let bytes = bytes?;
                out.write_all(&bytes).await?;
                digest.update(&bytes);
                received += bytes.len() as u64;
                on_received(received);
            }
            out.flush().await?;
            out.sync_all().await?;
        }
        if received < file.size {
            anyhow::bail!("the download stopped early; try again to go on from there");
        }
        if format!("{:x}", digest.finalize()) != file.sha256 {
            tokio::fs::remove_file(&part).await?;
            anyhow::bail!("{} did not match its checksum and was discarded", file.name);
        }
        tokio::fs::rename(&part, self.path(file)).await?;
        Ok(())
    }
}

fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Feed what is already in `part` to `digest`; returns its length.
async fn digest_of(part: &Path, digest: &mut Sha256) -> std::io::Result<u64> {
    let mut file = match tokio::fs::File::open(part).await {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    let mut buffer = vec![0; 1 << 20];
    let mut length = 0;
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            return Ok(length);
        }
        digest.update(&buffer[..read]);
        length += read as u64;
    }
}

fn ensure_room(dir: &Path, needed: u64) -> anyhow::Result<()> {
    let Some(free) = free_bytes(dir) else {
        return Ok(());
    };
    let gb = |bytes: u64| bytes as f64 / 1e9;
    anyhow::ensure!(
        free >= needed + FREE_MARGIN,
        "not enough disk space: {:.1} GB needed, {:.1} GB free",
        gb(needed + FREE_MARGIN),
        gb(free)
    );
    Ok(())
}

#[cfg(unix)]
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: a valid C string and a buffer the call fills in on success.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    #[allow(clippy::unnecessary_cast)] // the field widths differ by platform
    Some(stats.f_bavail as u64 * stats.f_frsize as u64)
}

#[cfg(not(unix))]
fn free_bytes(_dir: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn engine_cache_is_outside_the_legacy_release_pruning_root() {
        let profile = std::path::Path::new("/profile");
        assert_ne!(
            engine_directory(profile),
            profile.join("speech-models/speech-engine")
        );
    }
    use std::sync::{Arc, Mutex};

    use tokio::net::TcpListener;

    use super::*;

    const BODY: &[u8] = b"the weights of a very small model";

    fn sha256(bytes: &[u8]) -> &'static str {
        Box::leak(format!("{:x}", Sha256::digest(bytes)).into_boxed_str())
    }

    /// A file server; records the Range header of each request.
    async fn serve(
        ranges: bool,
        cut_at: Option<usize>,
    ) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = vec![0; 4096];
                let read = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read]).to_string();
                let range = request.lines().find_map(|line| {
                    line.to_lowercase()
                        .strip_prefix("range: ")
                        .map(str::to_string)
                });
                log.lock().unwrap().push(range.clone());
                let start: usize = range
                    .filter(|_| ranges)
                    .and_then(|range| {
                        range
                            .trim_start_matches("bytes=")
                            .trim_end_matches('-')
                            .parse()
                            .ok()
                    })
                    .unwrap_or(0);
                let status = if start > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let body = &BODY[start..cut_at.unwrap_or(BODY.len())];
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(body).await.unwrap();
            }
        });
        (address, seen)
    }

    fn model(dir: &Path, source: String, sha256: &'static str) -> Model {
        Model {
            dir: dir.into(),
            source,
            files: vec![ModelFile {
                name: "weights",
                size: BODY.len() as u64,
                sha256,
            }],
        }
    }

    #[tokio::test]
    async fn a_download_is_installed_once_its_digest_matches() {
        let dir = tempfile::tempdir().unwrap();
        let (source, _) = serve(true, None).await;
        let model = model(dir.path(), source, sha256(BODY));
        assert!(!model.installed());
        let mut progress = Vec::new();
        model
            .download(|received| progress.push(received))
            .await
            .unwrap();
        assert!(model.installed());
        assert_eq!(progress.last(), Some(&(BODY.len() as u64)));
        assert_eq!(std::fs::read(dir.path().join("weights")).unwrap(), BODY);
    }

    #[tokio::test]
    async fn an_interrupted_download_goes_on_from_where_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("weights.part"), &BODY[..10]).unwrap();
        let (source, seen) = serve(true, None).await;
        let model = model(dir.path(), source, sha256(BODY));
        assert_eq!(model.received_bytes(), 10);
        model.download(|_| {}).await.unwrap();
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [Some("bytes=10-".to_string())]
        );
        assert!(model.installed());
    }

    #[tokio::test]
    async fn a_server_without_ranges_sends_it_again_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("weights.part"), &BODY[..10]).unwrap();
        let (source, _) = serve(false, None).await;
        let model = model(dir.path(), source, sha256(BODY));
        model.download(|_| {}).await.unwrap();
        assert!(model.installed());
    }

    #[tokio::test]
    async fn a_short_answer_keeps_what_arrived_and_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let (source, _) = serve(true, Some(12)).await;
        let model = model(dir.path(), source, sha256(BODY));
        assert!(model.download(|_| {}).await.is_err());
        assert!(!model.installed());
        assert_eq!(model.received_bytes(), 12);
    }

    #[tokio::test]
    async fn a_file_with_the_wrong_digest_is_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let (source, _) = serve(true, None).await;
        let model = model(dir.path(), source, "0000");
        assert!(model
            .download(|_| {})
            .await
            .unwrap_err()
            .to_string()
            .contains("checksum"));
        assert!(!model.installed());
        assert_eq!(model.received_bytes(), 0);
    }

    #[tokio::test]
    async fn removing_it_twice_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let (source, _) = serve(true, None).await;
        let model = model(&dir.path().join("m"), source, sha256(BODY));
        model.download(|_| {}).await.unwrap();
        model.remove().unwrap();
        model.remove().unwrap();
        assert!(!model.installed());
    }

    /// The pinned source serves the smaller file with its pinned digest:
    /// `cargo test pinned_source -- --ignored`
    #[tokio::test]
    #[ignore = "downloads 356 MB"]
    async fn the_pinned_source_serves_the_pinned_file() {
        let dir = tempfile::tempdir().unwrap();
        let model = Model {
            dir: dir.path().into(),
            source: SOURCE.into(),
            files: vec![PROJECTOR],
        };
        model.download(|_| {}).await.unwrap();
        assert!(model.installed());
    }

    #[test]
    fn a_download_that_would_fill_the_disk_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        if free_bytes(dir.path()).is_some() {
            assert!(ensure_room(dir.path(), u64::MAX / 2)
                .unwrap_err()
                .to_string()
                .contains("disk space"));
        }
    }
}
