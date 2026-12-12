//! Authenticated, lazy acquisition of optional native components.
//!
//! Construction does no filesystem or network work. Call acquisition from a
//! background task only when a component is requested. A cache hit is verified
//! again, including the signed manifest, before handing out an open file.
use anyhow::{bail, ensure, Context, Result};
use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

pub mod native;

const MANIFEST_LIMIT: usize = 1 << 20;
const SIGNATURE_LIMIT: usize = 16 << 10;
const CODE_LIMIT: u64 = 512 << 20;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    SpeechEngine,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub id: String,
    pub kind: Kind,
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub version: String,
    pub target: String,
    pub abi: u32,
    pub artifacts: Vec<Artifact>,
}

#[derive(Clone)]
pub struct Config {
    base: reqwest::Url,
    directory: PathBuf,
    version: String,
    target: String,
    key: PublicKey,
}

impl Config {
    /// `base` is a release asset directory, ending in `/`. Trust is supplied by
    /// the application from its compiled release public key, never the network.
    pub fn new(
        base: &str,
        directory: &Path,
        version: &str,
        target: &str,
        public_key: &str,
    ) -> Result<Self> {
        Self::parse(base, directory, version, target, public_key, false)
    }

    fn parse(
        base: &str,
        directory: &Path,
        version: &str,
        target: &str,
        public_key: &str,
        local_test: bool,
    ) -> Result<Self> {
        let base = reqwest::Url::parse(base).context("Invalid pack base URL")?;
        let loopback = base.host_str().is_some_and(|h| {
            h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        });
        ensure!(
            base.scheme() == "https" || (local_test && base.scheme() == "http" && loopback),
            "Pack transport requires HTTPS"
        );
        ensure!(
            base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none()
                && base.host_str().is_some()
                && base.path().ends_with('/'),
            "Pack base must be a credential-free directory URL"
        );
        ensure!(
            directory.is_absolute()
                && !directory
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "Pack cache must be an absolute path without traversal"
        );
        ensure!(
            safe_component(version) && safe_component(target),
            "Invalid pack version or target"
        );
        Ok(Self {
            base,
            directory: directory.into(),
            version: version.into(),
            target: target.into(),
            key: PublicKey::decode(public_key).context("Invalid pack public key")?,
        })
    }

    #[cfg(test)]
    fn for_test(
        base: &str,
        directory: &Path,
        version: &str,
        target: &str,
        public_key: &str,
    ) -> Result<Self> {
        Self::parse(base, directory, version, target, public_key, true)
    }

    /// The cache root; per-version inventories live below it.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn verify_manifest(&self, bytes: &[u8], signature: &str) -> Result<Manifest> {
        ensure!(
            bytes.len() <= MANIFEST_LIMIT && signature.len() <= SIGNATURE_LIMIT,
            "Pack metadata exceeds its limit"
        );
        let signature = Signature::decode(signature).context("Invalid manifest signature")?;
        self.key
            .verify(bytes, &signature, false)
            .context("Invalid manifest signature")?;
        // Authentication intentionally precedes parsing or acting on metadata.
        let manifest: Manifest =
            serde_json::from_slice(bytes).context("Invalid signed pack manifest")?;
        ensure!(
            manifest.schema == 1
                && manifest.abi == 1
                && safe_component(&manifest.version)
                && manifest.target == self.target,
            "Pack manifest identity or ABI mismatch"
        );
        ensure!(
            !manifest.artifacts.is_empty() && manifest.artifacts.len() <= 512,
            "Invalid pack inventory length"
        );
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for artifact in &manifest.artifacts {
            ensure!(
                safe_component(&artifact.id) && safe_component(&artifact.file),
                "Invalid pack path component"
            );
            ensure!(
                ids.insert(artifact.id.to_ascii_lowercase())
                    && names.insert(artifact.file.to_ascii_lowercase()),
                "Duplicate pack identity or filename"
            );
            ensure!(
                artifact.sha256.len() == 64
                    && artifact
                        .sha256
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
                "Invalid pack digest"
            );
            ensure!(
                artifact.bytes > 0 && artifact.bytes <= CODE_LIMIT,
                "Invalid pack size"
            );
        }
        Ok(manifest)
    }

    fn artifact_directory(&self, manifest: &Manifest, entry: &Artifact) -> PathBuf {
        self.directory
            .join("engines")
            .join(format!("abi-{}", manifest.abi))
            .join(&entry.sha256)
    }

    // Acquisition and collection share a process-independent cache lock. A
    // manifest reference is durable before any engine is installed or collected.
    fn lock_cache(&self) -> Result<File> {
        ensure_private_chain(&self.directory, &self.directory)?;
        let file = open_lock(&self.directory.join("cache.lock"))?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(file)
    }

    fn root(&self) -> PathBuf {
        self.directory.join(&self.version).join(&self.target)
    }
    fn manifest_name(&self) -> String {
        format!("native-packs-{}.json", self.target)
    }

    fn cached_manifest(&self) -> Result<Manifest> {
        let root = self.root();
        validate_private_chain(&self.directory, &root)?;
        let data = read_bounded_file(&root.join("manifest.json"), MANIFEST_LIMIT)?;
        let signature = read_bounded_file(&root.join("manifest.minisig"), SIGNATURE_LIMIT)?;
        self.verify_manifest(
            &data,
            std::str::from_utf8(&signature).context("Invalid signature text")?,
        )
    }

    fn cached_artifact(
        &self,
        manifest: &Manifest,
        id: &str,
        kind: Kind,
    ) -> Result<VerifiedArtifact> {
        let entry = manifest
            .artifacts
            .iter()
            .find(|a| a.id == id && a.kind == kind)
            .context("Pack not in signed inventory")?;
        let directory = self.artifact_directory(manifest, entry);
        validate_private_chain(&self.directory, &directory)?;
        let lease = open_lock(&directory.join("lease"))?;
        fs2::FileExt::lock_shared(&lease)?;
        let path = directory.join("engine");
        let file = open_regular(&path)?;
        verify_file(&file, entry)?;
        Ok(VerifiedArtifact {
            file,
            path,
            entry: entry.clone(),
            _lease: lease,
        })
    }
}

fn open_lock(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let file = options.open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Cache lock is not a regular file"
    );
    Ok(file)
}

fn safe_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

/// Constructing a manager starts no background work. Cache mutations are
/// serialized across processes so collection cannot race engine acquisition.
pub struct Manager {
    config: Config,
}
impl Manager {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Blocking cache verification; use a background thread for large artifacts.
    pub fn cached(&self, id: &str, kind: Kind) -> Result<VerifiedArtifact> {
        let manifest = self.config.cached_manifest()?;
        self.config.cached_artifact(&manifest, id, kind)
    }

    /// Signed size of an artifact whose inventory is already cached.
    pub fn cached_bytes(&self, id: &str, kind: Kind) -> Option<u64> {
        let manifest = self.config.cached_manifest().ok()?;
        manifest
            .artifacts
            .iter()
            .find(|a| a.id == id && a.kind == kind)
            .map(|a| a.bytes)
    }

    /// Cheap presence check: the signed inventory lists the artifact and its
    /// cached file has the signed size. Contents are verified on admission.
    pub fn present(&self, id: &str, kind: Kind) -> bool {
        let Ok(manifest) = self.config.cached_manifest() else {
            return false;
        };
        let Some(entry) = manifest
            .artifacts
            .iter()
            .find(|a| a.id == id && a.kind == kind)
        else {
            return false;
        };
        let path = self
            .config
            .artifact_directory(&manifest, entry)
            .join("engine");
        open_regular(&path)
            .and_then(|file| Ok(file.metadata()?.len()))
            .is_ok_and(|bytes| bytes == entry.bytes)
    }

    /// Collect only engine digests no authenticated inventory references. Older
    /// app inventories remain references until that app explicitly removes one.
    pub fn prune_unreferenced(&self) -> Result<()> {
        let _lock = self.config.lock_cache()?;
        self.prune_unreferenced_locked()
    }

    /// Remove this app's inventory reference, preserving other app versions.
    pub fn remove_reference(&self) -> Result<()> {
        let _lock = self.config.lock_cache()?;
        let root = self.config.root();
        if std::fs::symlink_metadata(&root).is_ok() {
            validate_private_chain(&self.config.directory, &root)?;
        }
        match std::fs::remove_dir_all(&root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            result => result?,
        }
        self.prune_unreferenced_locked()
    }

    fn prune_unreferenced_locked(&self) -> Result<()> {
        let mut referenced = HashSet::new();
        for release in std::fs::read_dir(&self.config.directory)? {
            let release = release?;
            if release.file_name() == "engines" || !release.file_type()?.is_dir() {
                continue;
            }
            for target in std::fs::read_dir(release.path())? {
                let target = target?;
                if !target.file_type()?.is_dir() {
                    continue;
                }
                let root = target.path();
                if !root.join("manifest.json").exists() {
                    continue;
                }
                validate_private_chain(&self.config.directory, &root)?;
                let mut config = self.config.clone();
                config.target = target.file_name().to_string_lossy().into_owned();
                let bytes = read_bounded_file(&root.join("manifest.json"), MANIFEST_LIMIT)?;
                let signature = read_bounded_file(&root.join("manifest.minisig"), SIGNATURE_LIMIT)?;
                // Fail closed on an unreadable or invalid inventory. It may
                // belong to a newer application this collector cannot parse.
                let manifest = config.verify_manifest(&bytes, std::str::from_utf8(&signature)?)?;
                for entry in &manifest.artifacts {
                    referenced.insert(config.artifact_directory(&manifest, entry));
                }
            }
        }
        let engines = self.config.directory.join("engines");
        if !engines.exists() {
            return Ok(());
        }
        validate_private_chain(&self.config.directory, &engines)?;
        for abi in std::fs::read_dir(&engines)? {
            let abi = abi?;
            if !abi.file_type()?.is_dir() {
                continue;
            }
            validate_directory(&abi.path())?;
            for digest in std::fs::read_dir(abi.path())? {
                let digest = digest?;
                if digest.file_type()?.is_dir() && !referenced.contains(&digest.path()) {
                    validate_directory(&digest.path())?;
                    let lease = open_lock(&digest.path().join("lease"))?;
                    match fs2::FileExt::try_lock_exclusive(&lease) {
                        Ok(()) => std::fs::remove_dir_all(digest.path())?,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn acquire(&self, id: &str, kind: Kind) -> Result<VerifiedArtifact> {
        self.acquire_with_progress(id, kind, |_| {}).await
    }

    /// As [`Self::acquire`], reporting the artifact bytes received so far. A
    /// cache hit reports its whole size once.
    pub async fn acquire_with_progress(
        &self,
        id: &str,
        kind: Kind,
        mut on_received: impl FnMut(u64),
    ) -> Result<VerifiedArtifact> {
        ensure!(safe_component(id), "Invalid requested pack identity");
        let config = self.config.clone();
        let _cache_lock = tokio::task::spawn_blocking(move || config.lock_cache()).await??;
        let config = self.config.clone();
        let requested = id.to_owned();
        if let Ok(cached) = tokio::task::spawn_blocking(move || {
            let manifest = config.cached_manifest()?;
            config.cached_artifact(&manifest, &requested, kind)
        })
        .await?
        {
            on_received(cached.metadata().bytes);
            return Ok(cached);
        }
        // Redirects are not followed: release assets may use a signed redirect
        // target, handled explicitly below without accepting downgrade/credentials.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let manifest = match self.config.cached_manifest() {
            Ok(manifest) => manifest,
            Err(_) => {
                let name = self.config.manifest_name();
                let bytes =
                    read_response(&client, self.config.base.join(&name)?, MANIFEST_LIMIT).await?;
                let signature = read_response(
                    &client,
                    self.config.base.join(&(name + ".minisig"))?,
                    SIGNATURE_LIMIT,
                )
                .await?;
                let manifest = self
                    .config
                    .verify_manifest(&bytes, std::str::from_utf8(&signature)?)?;
                let root = self.config.root();
                ensure_private_chain(&self.config.directory, &root)?;
                atomic_write(&root, "manifest.json", &bytes)?;
                atomic_write(&root, "manifest.minisig", &signature)?;
                manifest
            }
        };
        let entry = manifest
            .artifacts
            .iter()
            .find(|a| a.id == id && a.kind == kind)
            .context("Pack not in signed inventory")?
            .clone();
        // A release may reference the very same ABI/digest as its predecessor.
        if let Ok(cached) = self.config.cached_artifact(&manifest, id, kind) {
            on_received(cached.metadata().bytes);
            return Ok(cached);
        }
        let directory = self.config.artifact_directory(&manifest, &entry);
        ensure_private_chain(&self.config.directory, &directory)?;
        let pending = Pending::new(&directory)?;
        let mut writer = tokio::fs::File::from_std(
            pending
                .file
                .as_ref()
                .context("Missing staging file")?
                .try_clone()?,
        );
        let mut response = send(&client, self.config.base.join(&entry.file)?).await?;
        if let Some(length) = response.content_length() {
            ensure!(length == entry.bytes, "Pack size mismatch");
        }
        let mut received = 0_u64;
        let mut hash = Sha256::new();
        while let Some(chunk) = response.chunk().await? {
            received = received
                .checked_add(chunk.len() as u64)
                .context("Pack size overflow")?;
            ensure!(received <= entry.bytes, "Pack exceeds signed size");
            hash.update(&chunk);
            writer.write_all(&chunk).await?;
            on_received(received);
        }
        ensure!(
            received == entry.bytes && format!("{:x}", hash.finalize()) == entry.sha256,
            "Pack size or digest mismatch"
        );
        writer.flush().await?;
        writer.sync_all().await?;
        drop(writer);
        pending.install(&directory.join("engine"))?;
        let config = self.config.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || config.cached_artifact(&manifest, &id, kind)).await?
    }
}

/// The constructor is private: callers can only obtain this by signed-manifest
/// and full-content verification. The open descriptor pins the verified inode.
pub struct VerifiedArtifact {
    file: File,
    path: PathBuf,
    entry: Artifact,
    // A mapped library retains its artifact and therefore this cross-process lease.
    _lease: File,
}
impl VerifiedArtifact {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn metadata(&self) -> &Artifact {
        &self.entry
    }
    pub fn read_bytes(&self) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        SnapshotReader::new(&self.file)?
            .take(self.entry.bytes + 1)
            .read_to_end(&mut result)?;
        ensure!(
            result.len() as u64 == self.entry.bytes
                && format!("{:x}", Sha256::digest(&result)) == self.entry.sha256,
            "Verified artifact changed"
        );
        Ok(result)
    }
    pub(crate) fn verify_again(&self) -> Result<()> {
        verify_file(&self.file, &self.entry)
    }
}

fn verify_file(file: &File, entry: &Artifact) -> Result<()> {
    ensure!(
        file.metadata()?.len() == entry.bytes,
        "Cached pack size mismatch"
    );
    let mut file = SnapshotReader::new(file)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut size = 0_u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        ensure!(size <= entry.bytes, "Cached pack grew");
        hash.update(&buffer[..count]);
    }
    ensure!(
        size == entry.bytes && format!("{:x}", hash.finalize()) == entry.sha256,
        "Cached pack digest mismatch"
    );
    Ok(())
}

// Cloning a file descriptor shares its seek position on Unix. Positional reads
// let callers verify/read the same held artifact concurrently without racing.
struct SnapshotReader<'a> {
    file: &'a File,
    offset: u64,
    #[cfg(not(any(unix, windows)))]
    fallback: File,
}

impl<'a> SnapshotReader<'a> {
    fn new(file: &'a File) -> std::io::Result<Self> {
        Ok(Self {
            file,
            offset: 0,
            #[cfg(not(any(unix, windows)))]
            fallback: file.try_clone()?,
        })
    }
}

impl Read for SnapshotReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        let count = std::os::unix::fs::FileExt::read_at(self.file, buffer, self.offset)?;
        #[cfg(windows)]
        let count = std::os::windows::fs::FileExt::seek_read(self.file, buffer, self.offset)?;
        #[cfg(not(any(unix, windows)))]
        let count = {
            use std::io::{Seek, SeekFrom};
            self.fallback.seek(SeekFrom::Start(self.offset))?;
            self.fallback.read(buffer)?
        };
        self.offset += count as u64;
        Ok(count)
    }
}

fn open_regular(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
        options.custom_flags(0x00200000);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "Pack cache entry is not a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o077 == 0
                && metadata.nlink() == 1,
            "Pack cache file is not private or has aliases"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            metadata.file_attributes() & 0x400 == 0,
            "Pack cache entry is a reparse point"
        );
    }
    Ok(file)
}
fn read_bounded_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    open_regular(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "Metadata exceeds limit");
    Ok(data)
}
fn validate_directory(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Unsafe pack cache directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "Pack cache directory is not private"
        );
    }
    Ok(())
}
fn ensure_private_chain(root: &Path, path: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(root)?;
    validate_directory(root)?;
    let mut current = root.to_path_buf();
    for part in path.strip_prefix(root)?.components() {
        ensure!(
            matches!(part, std::path::Component::Normal(_)),
            "Invalid cache path"
        );
        current.push(part);
        if let Err(error) = builder.create(&current) {
            if error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(error.into());
            }
        }
        validate_directory(&current)?;
    }
    Ok(())
}
fn validate_private_chain(root: &Path, path: &Path) -> Result<()> {
    validate_directory(root)?;
    let mut current = root.to_path_buf();
    for part in path.strip_prefix(root)?.components() {
        ensure!(
            matches!(part, std::path::Component::Normal(_)),
            "Invalid cache path"
        );
        current.push(part);
        validate_directory(&current)?;
    }
    Ok(())
}

struct Pending {
    file: Option<File>,
    path: PathBuf,
}
impl Pending {
    fn new(directory: &Path) -> Result<Self> {
        for _ in 0..32 {
            let count = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = directory.join(format!(".pending-{}-{count}", std::process::id()));
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            match options.open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        file: Some(file),
                        path,
                    })
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        bail!("Cannot create private pack staging file")
    }
    fn install(mut self, destination: &Path) -> Result<()> {
        self.file
            .as_ref()
            .context("Missing staging file")?
            .sync_all()?;
        drop(self.file.take());
        std::fs::rename(&self.path, destination)?;
        #[cfg(unix)]
        {
            File::open(destination.parent().context("Missing cache parent")?)?.sync_all()?;
        }
        Ok(())
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}
fn atomic_write(directory: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut pending = Pending::new(directory)?;
    pending
        .file
        .as_mut()
        .context("Missing staging file")?
        .write_all(data)?;
    pending.install(&directory.join(name))
}

async fn send(client: &reqwest::Client, mut url: reqwest::Url) -> Result<reqwest::Response> {
    for _ in 0..6 {
        let response = client.get(url.clone()).send().await?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .context("Redirect has no location")?
                .to_str()?;
            let next = url.join(location)?;
            ensure!(
                next.scheme() == "https" && next.username().is_empty() && next.password().is_none(),
                "Unsafe pack redirect"
            );
            url = next;
            continue;
        }
        return Ok(response.error_for_status()?);
    }
    bail!("Too many pack redirects")
}
async fn read_response(
    client: &reqwest::Client,
    url: reqwest::Url,
    limit: usize,
) -> Result<Vec<u8>> {
    let response = send(client, url).await?;
    if let Some(length) = response.content_length() {
        ensure!(length <= limit as u64, "Metadata exceeds limit");
    }
    let mut stream = response.bytes_stream();
    let mut data = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        ensure!(data.len() + chunk.len() <= limit, "Metadata exceeds limit");
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

#[cfg(test)]
mod tests;
