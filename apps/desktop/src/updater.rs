//! Signed desktop update transport: manifest check, verified download and
//! staging, and installation. The presentation state machine is
//! `shell::updater`.
//!
//! The wire format, public key, target names, status transitions, and error
//! wording match the pinned Tauri updater. This implementation is independent
//! of a webview runtime and keeps installation behind an explicit user action.

use std::collections::HashMap;
use std::io::Write as _;
#[cfg(target_os = "macos")]
use std::path::Component;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use futures::StreamExt as _;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;
use server_contract::DEFAULT_UPDATE_REPOSITORY;
use shell::updater::UpdateRelease;

const UPDATE_PUBLIC_KEY: &str = include_str!("../packaging/updater-public-key.pub.b64");
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
#[cfg(not(test))]
const MAX_MANIFEST_SIGNATURE_BYTES: usize = 64 * 1024;
const MAX_UPDATE_BYTES: usize = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct ManifestPlatform {
    url: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    #[serde(alias = "name")]
    version: String,
    notes: Option<String>,
    url: Option<String>,
    signature: Option<String>,
    platforms: Option<HashMap<String, ManifestPlatform>>,
    #[serde(default)]
    disabled: bool,
    #[serde(default, alias = "allowDowngrade")]
    allow_downgrade: bool,
}

pub fn enabled() -> bool {
    if cfg!(debug_assertions) && std::env::var_os("CHRO_ENABLE_AUTO_UPDATER").is_none() {
        return false;
    }
    match std::env::var("CHRO_ENABLE_AUTO_UPDATER") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}

pub fn target() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("darwin-aarch64"),
        ("macos", "x86_64") => Ok("darwin-x86_64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        ("windows", "x86") => Ok("windows-i686"),
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("linux", "aarch64") => Ok("linux-aarch64"),
        (os, arch) => Err(format!("Updates are not available for {os}-{arch}.")),
    }
}

pub async fn check_for_update() -> Result<Option<UpdateRelease>, String> {
    if !enabled() {
        return Ok(None);
    }
    let target = target()?;
    let endpoint = std::env::var("CHRO_UPDATE_ENDPOINT")
        .unwrap_or_else(|_| default_endpoint(target).expect("valid compiled update repository"));
    fetch_update_manifest(&endpoint, target, env!("CARGO_PKG_VERSION")).await
}

async fn fetch_update_manifest(
    endpoint: &str,
    target: &str,
    current_version: &str,
) -> Result<Option<UpdateRelease>, String> {
    require_secure_url(endpoint)?;
    let client = reqwest::Client::builder()
        .user_agent(format!("chro-gpui/{}", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(endpoint)
        .send()
        .await
        .map_err(format_network_error)?;
    if !response.status().is_success() {
        return Err(format!("Update check failed with {}.", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_MANIFEST_BYTES as u64)
    {
        return Err("The update manifest is unexpectedly large.".into());
    }
    let bytes = response.bytes().await.map_err(format_network_error)?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("The update manifest is unexpectedly large.".into());
    }
    #[cfg(not(test))]
    {
        let signature_url = manifest_signature_url(endpoint)?;
        let response = client
            .get(&signature_url)
            .send()
            .await
            .map_err(format_network_error)?;
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|size| size > MAX_MANIFEST_SIGNATURE_BYTES as u64)
        {
            return Err("The update manifest signature is unavailable.".into());
        }
        let signature = response.bytes().await.map_err(format_network_error)?;
        if signature.len() > MAX_MANIFEST_SIGNATURE_BYTES {
            return Err("The update manifest signature is unexpectedly large.".into());
        }
        verify_manifest_signature(&bytes, &signature)?;
    }
    let release = parse_manifest(&bytes, target)?;
    if release.disabled {
        return Ok(None);
    }
    let remote = Version::parse(release.version.trim_start_matches(['v', 'V']))
        .map_err(|error| format!("Invalid update version: {error}"))?;
    let current = Version::parse(current_version)
        .map_err(|error| format!("Invalid application version: {error}"))?;
    Ok((remote > current || (release.allow_downgrade && remote != current)).then_some(release))
}

#[cfg(not(test))]
fn verify_manifest_signature(manifest: &[u8], encoded_signature: &[u8]) -> Result<(), String> {
    let public_key = decode_base64_text(UPDATE_PUBLIC_KEY, "public key")?;
    let public_key = PublicKey::decode(&public_key)
        .map_err(|_| "The update public key is invalid.".to_string())?;
    let encoded_signature = std::str::from_utf8(encoded_signature)
        .map_err(|_| "The update manifest signature is invalid.".to_string())?;
    let signature = Signature::decode(encoded_signature)
        .map_err(|_| "The update manifest signature is invalid.".to_string())?;
    public_key
        .verify(manifest, &signature, false)
        .map_err(|_| "The update manifest signature is invalid.".to_string())
}

fn default_endpoint(target: &str) -> Result<String, String> {
    let repository = option_env!("CHRO_UPDATE_REPOSITORY").unwrap_or(DEFAULT_UPDATE_REPOSITORY);
    validate_update_repository(repository)?;
    Ok(format!(
        "https://github.com/{repository}/releases/latest/download/latest-{target}.json"
    ))
}

/// Release target whose optional native components this build loads.
const NATIVE_PACK_TARGET: &str = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "aarch64-apple-darwin"
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    "x86_64-apple-darwin"
} else if cfg!(all(windows, target_arch = "x86_64")) {
    "x86_64-pc-windows-msvc"
} else {
    "unsupported"
};

/// Trust for the optional native components published with this exact
/// release: its own tag, never latest, and the updater's compiled key.
pub fn native_pack_config(directory: &Path) -> anyhow::Result<native_packs::Config> {
    let repository = option_env!("CHRO_UPDATE_REPOSITORY").unwrap_or(DEFAULT_UPDATE_REPOSITORY);
    validate_update_repository(repository).map_err(anyhow::Error::msg)?;
    let version = env!("CARGO_PKG_VERSION");
    let public_key =
        decode_base64_text(UPDATE_PUBLIC_KEY, "public key").map_err(anyhow::Error::msg)?;
    native_packs::Config::new(
        &format!("https://github.com/{repository}/releases/download/v{version}/"),
        directory,
        version,
        NATIVE_PACK_TARGET,
        &public_key,
    )
}

fn validate_update_repository(repository: &str) -> Result<(), String> {
    let mut parts = repository.split('/');
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    if parts.next().is_some_and(valid_part)
        && parts.next().is_some_and(valid_part)
        && parts.next().is_none()
    {
        Ok(())
    } else {
        Err("The compiled update repository must be in owner/repository form.".into())
    }
}

fn parse_manifest(bytes: &[u8], target: &str) -> Result<UpdateRelease, String> {
    let manifest: Manifest = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid update manifest: {error}"))?;
    let platform = if let Some(platforms) = manifest.platforms {
        platforms
            .into_iter()
            .find_map(|(name, platform)| (name == target).then_some(platform))
            .ok_or_else(|| format!("The update manifest does not contain {target}."))?
    } else {
        ManifestPlatform {
            url: manifest
                .url
                .ok_or_else(|| "The update manifest has no download URL.".to_string())?,
            signature: manifest
                .signature
                .ok_or_else(|| "The update manifest has no signature.".to_string())?,
        }
    };
    require_secure_url(&platform.url)?;
    Version::parse(manifest.version.trim_start_matches(['v', 'V']))
        .map_err(|error| format!("Invalid update version: {error}"))?;
    if platform.signature.trim().is_empty() {
        return Err("The update manifest has an empty signature.".into());
    }
    Ok(UpdateRelease {
        version: manifest.version.trim().to_string(),
        release_notes: manifest.notes,
        download_url: platform.url,
        signature: platform.signature,
        disabled: manifest.disabled,
        allow_downgrade: manifest.allow_downgrade,
    })
}

fn require_secure_url(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| "The update URL must be a valid absolute URL.".to_string())?;
    let has_no_credentials = parsed.username().is_empty() && parsed.password().is_none();
    let secure = parsed.scheme() == "https" && parsed.host().is_some();
    let test_loopback = cfg!(test)
        && parsed.scheme() == "http"
        && parsed
            .host_str()
            .is_some_and(|host| matches!(host, "127.0.0.1" | "::1"));
    if has_no_credentials && (secure || test_loopback) {
        return Ok(());
    }
    Err("The update URL must use HTTPS without embedded credentials.".into())
}

fn manifest_signature_url(endpoint: &str) -> Result<String, String> {
    require_secure_url(endpoint)?;
    let suffix_at = endpoint
        .char_indices()
        .find_map(|(index, character)| matches!(character, '?' | '#').then_some(index))
        .unwrap_or(endpoint.len());
    Ok(format!(
        "{}.minisig{}",
        &endpoint[..suffix_at],
        &endpoint[suffix_at..]
    ))
}

pub async fn download_and_stage(
    release: &UpdateRelease,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    require_secure_url(&release.download_url)?;
    let suffix = staged_package_suffix(&release.download_url)?;
    let safe_version = release
        .version
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    let directory = settings::app_data_dir().join("updates");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create the update directory: {error}"))?;
    let mut staged = tempfile::Builder::new()
        .prefix(&format!("chro-{safe_version}-"))
        .suffix(suffix)
        .tempfile_in(&directory)
        .map_err(|error| format!("Could not stage the update: {error}"))?;
    let (public_key, signature) = decode_signature_material(&release.signature)?;
    let mut verifier = public_key
        .verify_stream(&signature)
        .map_err(|_| "The update signature is invalid.".to_string())?;
    let response = reqwest::Client::builder()
        .user_agent(format!("chro-gpui/{}", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(15 * 60))
        .build()
        .map_err(|error| error.to_string())?
        .get(&release.download_url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(format_network_error)?;
    if !response.status().is_success() {
        return Err(format!(
            "Update download failed with {}.",
            response.status()
        ));
    }
    let total = response.content_length();
    if total.is_some_and(|total| total > MAX_UPDATE_BYTES as u64) {
        return Err("The update package exceeds the 2 GiB safety limit.".into());
    }
    let mut downloaded = 0_u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(format_network_error)?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_UPDATE_BYTES as u64 {
            return Err("The update package exceeds the 2 GiB safety limit.".into());
        }
        staged
            .write_all(&chunk)
            .map_err(|error| format!("Could not stage the update: {error}"))?;
        verifier.update(&chunk);
        progress(downloaded, total);
    }
    verifier.finalize().map_err(|_| {
        "The downloaded update failed signature validation. Reinstall from the latest DMG."
            .to_string()
    })?;
    staged
        .as_file()
        .sync_all()
        .map_err(|error| format!("Could not finalize the update: {error}"))?;
    let (_file, final_path) = staged
        .keep()
        .map_err(|error| format!("Could not finalize the update: {}", error.error))?;
    Ok(final_path)
}

fn staged_package_suffix(download_url: &str) -> Result<&'static str, String> {
    let url = url::Url::parse(download_url)
        .map_err(|_| "The update package URL is invalid.".to_string())?;
    let path = url.path().to_ascii_lowercase();
    if path.ends_with(".tar.gz") {
        Ok(".tar.gz")
    } else if path.ends_with(".tgz") {
        Ok(".tgz")
    } else if path.ends_with(".msi") {
        Ok(".msi")
    } else if path.ends_with(".exe") {
        Ok(".exe")
    } else if path.ends_with(".appimage") {
        Ok(".AppImage")
    } else {
        Err("The update package has an unsupported file type.".into())
    }
}

fn decode_signature_material(encoded_signature: &str) -> Result<(PublicKey, Signature), String> {
    let public_key = decode_base64_text(UPDATE_PUBLIC_KEY, "public key")?;
    let signature = decode_base64_text(encoded_signature, "signature")?;
    let public_key = PublicKey::decode(&public_key)
        .map_err(|_| "The update public key is invalid.".to_string())?;
    let signature = Signature::decode(&signature)
        .map_err(|_| "The update signature is invalid.".to_string())?;
    Ok((public_key, signature))
}

fn decode_base64_text(value: &str, label: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|_| format!("The update {label} is not valid base64."))?;
    String::from_utf8(bytes).map_err(|_| format!("The update {label} is not UTF-8."))
}

/// Flush all windows before the platform-specific installation barrier.
pub async fn prepare_install(
    writes: impl std::future::Future<Output = ()>,
    platform_ready: impl std::future::Future<Output = Result<(), String>>,
    install: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    writes.await;
    platform_ready.await?;
    install()
}

/// Arguments the relaunched app receives. The person's own profile relaunches
/// with none, exactly as the Dock or Start menu opens it: naming its directory
/// with `--data-dir` would select an isolated profile in releases up to 0.1.72
/// and show an empty database. Only an isolated profile is carried over.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn relaunch_arguments(isolated_profile: Option<&Path>) -> Vec<std::ffi::OsString> {
    isolated_profile
        .map(|directory| vec!["--data-dir".into(), directory.into()])
        .unwrap_or_default()
}

pub fn install_and_restart(package_path: &Path, expected_version: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        install_macos_and_restart(package_path, expected_version)
    }
    #[cfg(target_os = "windows")]
    {
        install_windows_and_restart(package_path, expected_version)
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = (package_path, expected_version);
        Err("Automatic installation is not available on this platform.".into())
    }
}

#[cfg(target_os = "macos")]
fn install_macos_and_restart(package_path: &Path, expected_version: &str) -> Result<(), String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the running app: {error}"))?;
    let app_path = macos_app_path(&executable)?;
    let parent = app_path
        .parent()
        .ok_or_else(|| "Could not locate the application directory.".to_string())?;
    let extraction = tempfile::Builder::new()
        .prefix(".chro-update-")
        .tempdir_in(parent)
        .map_err(|error| format!("Could not create the update workspace: {error}"))?;
    let package = std::fs::File::open(package_path)
        .map_err(|error| format!("Could not open the update package: {error}"))?;
    let decoder = flate2::read::GzDecoder::new(package);
    let mut archive = tar::Archive::new(decoder);
    for entry in archive
        .entries()
        .map_err(|error| format!("Could not read the update package: {error}"))?
    {
        let mut entry = entry.map_err(|error| format!("Invalid update entry: {error}"))?;
        let path = entry
            .path()
            .map_err(|error| format!("Invalid update path: {error}"))?;
        if path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err("The update package contains an unsafe path.".into());
        }
        entry
            .unpack_in(extraction.path())
            .map_err(|error| format!("Could not extract the update package: {error}"))?;
    }
    let new_app = find_single_app_bundle(extraction.path())?;
    let actual_version = macos_bundle_version(&new_app)?;
    ensure_expected_version(expected_version, &actual_version)?;
    let expected_binary = new_app.join("Contents/MacOS").join(
        executable
            .file_name()
            .ok_or_else(|| "The running app executable has no file name.".to_string())?,
    );
    if !expected_binary.is_file() {
        return Err("The update package does not contain the Chro GPUI executable.".into());
    }
    let signature_status = process::std_command("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&new_app)
        .status()
        .map_err(|error| format!("Could not verify the app code signature: {error}"))?;
    if !signature_status.success() {
        return Err("The downloaded update failed code signature validation. Reinstall from the latest DMG.".into());
    }

    let backup = parent.join(format!(
        ".{}.pre-update-{}",
        app_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Chro GPUI.app"),
        std::process::id()
    ));
    std::fs::rename(&app_path, &backup).map_err(|error| {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            "Chro cannot replace this installation. Move it to Applications or reinstall from the latest DMG.".to_string()
        } else {
            format!("Could not back up the current app: {error}")
        }
    })?;
    if let Err(error) = std::fs::rename(&new_app, &app_path) {
        let rollback = std::fs::rename(&backup, &app_path);
        return Err(match rollback {
            Ok(()) => format!("Could not install the update; the previous app was restored: {error}"),
            Err(rollback_error) => format!(
                "Could not install or restore the app. The backup remains at {}: {error}; rollback: {rollback_error}",
                backup.display()
            ),
        });
    }
    // The old server may be executing from the renamed bundle. Only a
    // subsequent launch can safely collect it after the generation exits.
    if let Err(error) = std::fs::remove_file(package_path) {
        tracing::warn!(path = %package_path.display(), %error, "failed to remove staged update package");
    }
    let relaunch = relaunch_arguments(settings::isolated_app_data_dir().as_deref());
    let status = process::std_command("/bin/sh")
        .arg("-c")
        .arg("while kill -0 \"$1\" 2>/dev/null; do sleep 0.1; done; app=\"$2\"; shift 2; exec /usr/bin/open -n \"$app\" \"$@\"")
        .arg("chro-restart")
        .arg(std::process::id().to_string())
        .arg(&app_path)
        .args(if relaunch.is_empty() {
            Vec::new()
        } else {
            std::iter::once("--args".into()).chain(relaunch).collect()
        })
        .spawn()
        .map_err(|error| format!("The update installed but Chro could not restart: {error}"))?;
    drop(status);
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_bundle_version(app: &Path) -> Result<String, String> {
    let output = process::std_command("/usr/bin/plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .map_err(|error| format!("Could not inspect the update version: {error}"))?;
    if !output.status.success() {
        return Err("The update package has no readable application version.".into());
    }
    String::from_utf8(output.stdout)
        .map(|version| version.trim().to_string())
        .map_err(|_| "The update package version is not UTF-8.".into())
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn ensure_expected_version(expected: &str, actual: &str) -> Result<(), String> {
    let parse = |version: &str| Version::parse(version.trim().trim_start_matches(['v', 'V']));
    let expected = parse(expected).map_err(|_| "The expected update version is invalid.")?;
    let actual = parse(actual).map_err(|_| "The packaged application version is invalid.")?;
    if expected == actual {
        Ok(())
    } else {
        Err(format!(
            "The signed package version {actual} does not match manifest version {expected}."
        ))
    }
}

/// Remove packages left by interrupted downloads/installer handoff. Updater
/// state is intentionally not persisted, so no file in this directory is
/// resumable after a process restart.
pub fn cleanup_stale_artifacts() {
    let updates = settings::app_data_dir().join("updates");
    if let Ok(entries) = std::fs::read_dir(&updates) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_staged = path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("chro-"));
            if is_staged {
                if let Err(error) = std::fs::remove_file(&path) {
                    tracing::warn!(path = %path.display(), %error, "failed to remove stale update package");
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    cleanup_stale_macos_backups();
}

#[cfg(target_os = "macos")]
fn cleanup_stale_macos_backups() {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let Ok(app) = macos_app_path(&executable) else {
        return;
    };
    let Some(parent) = app.parent() else {
        return;
    };
    let prefix = format!(
        ".{}.pre-update-",
        app.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Chro.app")
    );
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_backup = path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix));
            if is_backup && !backup_in_use(&path) {
                if let Err(error) = std::fs::remove_dir_all(&path) {
                    tracing::warn!(path = %path.display(), %error, "failed to remove stale app backup");
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn backup_in_use(backup: &Path) -> bool {
    // Scan only when backups exist. This also covers another profile and
    // the gap between retiring runtime.json and the server actually exiting.
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        sysinfo::ProcessRefreshKind::new().with_exe(sysinfo::UpdateKind::Always),
    );
    system
        .processes()
        .values()
        .any(|p| p.exe().is_some_and(|exe| exe.starts_with(backup)))
}

#[cfg(target_os = "macos")]
fn macos_app_path(executable: &Path) -> Result<PathBuf, String> {
    let mut cursor = executable;
    while let Some(parent) = cursor.parent() {
        if cursor
            .extension()
            .is_some_and(|extension| extension == "app")
        {
            return Ok(cursor.to_path_buf());
        }
        cursor = parent;
    }
    Err("Automatic updates only work from a packaged .app bundle.".into())
}

#[cfg(target_os = "macos")]
fn find_single_app_bundle(root: &Path) -> Result<PathBuf, String> {
    fn visit(directory: &Path, found: &mut Vec<PathBuf>, depth: usize) -> Result<(), String> {
        if depth > 3 {
            return Ok(());
        }
        for entry in std::fs::read_dir(directory)
            .map_err(|error| format!("Could not inspect the update package: {error}"))?
        {
            let path = entry
                .map_err(|error| format!("Could not inspect the update package: {error}"))?
                .path();
            if path.extension().is_some_and(|extension| extension == "app") {
                found.push(path);
            } else if path.is_dir() {
                visit(&path, found, depth + 1)?;
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    visit(root, &mut found, 0)?;
    match found.as_slice() {
        [app] => Ok(app.clone()),
        [] => Err("The update package contains no .app bundle.".into()),
        _ => Err("The update package contains more than one .app bundle.".into()),
    }
}

#[cfg(target_os = "windows")]
fn install_windows_and_restart(package_path: &Path, expected_version: &str) -> Result<(), String> {
    validate_windows_installer(package_path)?;
    let actual_version = windows_installer_version(package_path)?;
    ensure_expected_version(expected_version, &actual_version)?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the updater helper: {error}"))?;
    let helper =
        package_path.with_file_name(format!("chro-update-helper-{}.exe", std::process::id()));
    std::fs::copy(&executable, &helper)
        .map_err(|error| format!("Could not stage the update helper: {error}"))?;
    process::std_command(helper)
        .arg("--chro-updater-helper")
        .arg(package_path)
        .arg(expected_version)
        .arg(std::process::id().to_string())
        .arg(executable)
        .args(settings::isolated_app_data_dir())
        .spawn()
        .map_err(|error| format!("Could not start the update helper: {error}"))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn validate_windows_installer(package_path: &Path) -> Result<String, String> {
    let extension = package_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension != "exe" && extension != "msi" {
        return Err("The Windows update is not an EXE or MSI installer.".into());
    }
    Ok(extension)
}

#[cfg(target_os = "windows")]
fn windows_installer_version(package_path: &Path) -> Result<String, String> {
    const VERSION_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$path = $env:CHRO_UPDATE_PACKAGE
$extension = [IO.Path]::GetExtension($path).ToLowerInvariant()
if ($extension -eq '.msi') {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $installer.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installer, @($path, 0))
    $query = "SELECT ``Value`` FROM ``Property`` WHERE ``Property``='ProductVersion'"
    $view = $database.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $database, @($query))
    $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null) | Out-Null
    $record = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)
    if ($null -eq $record) { throw 'MSI has no ProductVersion property' }
    $record.GetType().InvokeMember('StringData', 'GetProperty', $null, $record, 1)
} else {
    (Get-Item -LiteralPath $path).VersionInfo.ProductVersion
}
"#;
    let output = process::std_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", VERSION_SCRIPT])
        .env("CHRO_UPDATE_PACKAGE", package_path)
        .output()
        .map_err(|error| format!("Could not inspect the Windows update version: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "The Windows update has no readable package version: {}",
            detail.trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map(|version| version.trim().to_string())
        .map_err(|_| "The Windows update version is not UTF-8.".into())
}

#[cfg(any(windows, test))]
fn wait_for_process_exit(pid: u32, interval: std::time::Duration) {
    let pid = sysinfo::Pid::from_u32(pid);
    let snapshot = || {
        let mut system = sysinfo::System::new();
        system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[pid]),
            sysinfo::ProcessRefreshKind::new(),
        );
        system
            .process(pid)
            .filter(|process| process.status() != sysinfo::ProcessStatus::Zombie)
            .map(|process| process.start_time())
    };
    let Some(started) = snapshot() else {
        return;
    };
    while snapshot() == Some(started) {
        std::thread::sleep(interval);
    }
}

#[cfg(target_os = "windows")]
fn report_windows_install_failure(log_path: &Path, message: &str) {
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let _ = writeln!(log, "\nChro updater: {message}");
    }
    if let Err(error) = process::std_command("notepad.exe").arg(log_path).spawn() {
        eprintln!("Chro update failed: {message}; could not open installer log: {error}");
    }
}

#[cfg(target_os = "windows")]
pub fn run_windows_installer_helper_from_args() -> Result<bool, String> {
    let args = std::env::args_os().collect::<Vec<_>>();
    if args.get(1).and_then(|arg| arg.to_str()) != Some("--chro-updater-helper") {
        return Ok(false);
    }
    let package_path = args
        .get(2)
        .map(PathBuf::from)
        .ok_or_else(|| "The updater helper has no package path.".to_string())?;
    let expected_version = args
        .get(3)
        .and_then(|version| version.to_str())
        .ok_or_else(|| "The updater helper has no expected package version.".to_string())?;
    let extension = validate_windows_installer(&package_path)?;
    let actual_version = windows_installer_version(&package_path)?;
    ensure_expected_version(expected_version, &actual_version)?;
    let parent_pid = args
        .get(4)
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| "The updater helper has no parent process id.".to_string())?;
    wait_for_process_exit(parent_pid, std::time::Duration::from_millis(100));
    let log_path = package_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("update-install.log");
    let mut command = if extension == "msi" {
        let mut command = process::std_command("msiexec.exe");
        command
            .arg("/i")
            .arg(&package_path)
            .arg("/passive")
            .arg("/norestart")
            .arg("/log")
            .arg(&log_path);
        command
    } else {
        let mut command = process::std_command(&package_path);
        command.arg("/UPDATE");
        command
    };
    let status = match command.status() {
        Ok(status) => status,
        Err(error) => {
            let message = format!("Could not start the update installer: {error}");
            report_windows_install_failure(&log_path, &message);
            return Err(message);
        }
    };
    if !status.success() {
        let message = format!("The update installer exited with {status}.");
        report_windows_install_failure(&log_path, &message);
        return Err(message);
    }
    if let Some(executable) = args.get(5) {
        let mut restart = process::std_command(executable);
        restart.args(relaunch_arguments(args.get(6).map(Path::new)));
        restart
            .spawn()
            .map_err(|error| format!("The update installed but Chro could not restart: {error}"))?;
    }
    if let Err(error) = std::fs::remove_file(&package_path) {
        tracing::warn!(path = %package_path.display(), %error, "failed to remove staged Windows installer");
    }
    if let Err(error) = std::fs::remove_file(&log_path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %log_path.display(), %error, "failed to remove Windows installer log");
        }
    }
    Ok(true)
}

fn format_network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "The update request timed out. Please try again later.".into()
    } else {
        "Failed to update. Please try again later.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_keeps_the_users_own_profile_and_forwards_only_an_isolated_one() {
        assert!(relaunch_arguments(None).is_empty());
        let isolated = Path::new("/tmp/chro-parity");
        assert_eq!(
            relaunch_arguments(Some(isolated)),
            [std::ffi::OsString::from("--data-dir"), isolated.into()]
        );
    }

    #[test]
    fn native_packs_trust_this_release_with_the_compiled_updater_key() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("chro-native-packs");
        let config = native_pack_config(&directory).unwrap();
        assert_eq!(config.directory(), directory);
        assert!(native_pack_config(Path::new("relative/packs")).is_err());
        assert!(native_pack_config(&directory.join("../escape")).is_err());
    }
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[cfg(unix)]
    #[test]
    fn update_helper_waits_for_the_exact_parent_and_not_a_stale_snapshot() {
        let mut process = process::std_command("sh")
            .args(["-c", "printf ready; IFS= read -r release"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0; 5];
        std::io::Read::read_exact(&mut process.stdout.take().unwrap(), &mut ready).unwrap();
        assert_eq!(&ready, b"ready");
        let pid = process.id();
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            wait_for_process_exit(pid, std::time::Duration::from_millis(5));
            let _ = sender.send(());
        });
        let waited_while_alive = matches!(
            receiver.recv_timeout(std::time::Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        std::io::Write::write_all(&mut process.stdin.take().unwrap(), b"exit\n").unwrap();
        let finished = receiver.recv_timeout(std::time::Duration::from_secs(2));
        if finished.is_err() {
            let _ = process.kill();
        }
        let status = process.wait().unwrap();
        assert!(
            waited_while_alive,
            "the helper returned while its parent was alive"
        );
        assert!(
            finished.is_ok(),
            "the helper did not observe its parent's exit"
        );
        assert!(status.success());
        waiter.join().unwrap();
    }

    #[tokio::test]
    async fn install_waits_for_writes_and_platform_barrier() {
        use std::sync::{Arc, Mutex};
        let events = Arc::new(Mutex::new(Vec::new()));
        let writes = events.clone();
        let stop = events.clone();
        let install = events.clone();
        prepare_install(
            async move {
                writes.lock().unwrap().push("writes");
            },
            async move {
                stop.lock().unwrap().push("platform");
                Ok(())
            },
            move || {
                install.lock().unwrap().push("install");
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(*events.lock().unwrap(), ["writes", "platform", "install"]);
    }

    #[tokio::test]
    async fn failed_drain_never_launches_the_installer() {
        let result = prepare_install(async {}, async { Err("drain failed".into()) }, || {
            panic!("installer started")
        })
        .await;
        assert_eq!(result.unwrap_err(), "drain failed");
    }

    async fn serve_once(
        status: &'static str,
        body: Vec<u8>,
        declared_length: Option<usize>,
        path: &str,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0_u8; 4096];
            let _ = stream.read(&mut request).await;
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                declared_length.unwrap_or(body.len())
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        format!("http://{address}/{path}")
    }

    fn invalid_prehashed_signature_for_compiled_key() -> String {
        let public_key = decode_base64_text(UPDATE_PUBLIC_KEY, "public key").unwrap();
        let encoded_key = public_key.lines().nth(1).unwrap();
        let key = base64::engine::general_purpose::STANDARD
            .decode(encoded_key)
            .unwrap();
        let mut signature = vec![0_u8; 74];
        signature[..2].copy_from_slice(b"ED");
        signature[2..10].copy_from_slice(&key[2..10]);
        let signature = format!(
            "untrusted comment: synthetic invalid signature\n{}\ntrusted comment: test\n{}",
            base64::engine::general_purpose::STANDARD.encode(signature),
            base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        );
        base64::engine::general_purpose::STANDARD.encode(signature)
    }

    #[test]
    fn parses_dynamic_and_static_manifests_for_the_exact_target() {
        let dynamic = parse_manifest(
            br#"{"version":"0.1.48","notes":"Ship","url":"https://example.com/a","signature":"sig"}"#,
            "darwin-aarch64",
        )
        .unwrap();
        assert_eq!(dynamic.version, "0.1.48");
        let static_release = parse_manifest(
            br#"{"version":"v0.1.49","platforms":{"darwin-aarch64":{"url":"https://example.com/a","signature":"sig"}}}"#,
            "darwin-aarch64",
        )
        .unwrap();
        assert_eq!(static_release.version, "v0.1.49");
        assert!(parse_manifest(
            br#"{"version":"0.1.49","platforms":{"windows-x86_64":{"url":"https://example.com/a","signature":"sig"}}}"#,
            "darwin-aarch64"
        )
        .is_err());
    }

    #[test]
    fn unsafe_update_urls_and_archive_paths_are_rejected() {
        assert!(require_secure_url("javascript:alert(1)").is_err());
        assert!(require_secure_url("http://example.com/update").is_err());
        assert!(require_secure_url("https://token@example.com/update").is_err());
        assert!(require_secure_url("https://example.com/update").is_ok());
        assert_eq!(
            manifest_signature_url("https://example.com/latest.json?token=secret").unwrap(),
            "https://example.com/latest.json.minisig?token=secret"
        );
    }

    #[test]
    fn staged_package_keeps_the_platform_installer_extension() {
        assert_eq!(
            staged_package_suffix("https://example.com/Chro.app.tar.gz?download=1").unwrap(),
            ".tar.gz"
        );
        assert_eq!(
            staged_package_suffix("https://example.com/Chro_0.1.48_x64.MSI").unwrap(),
            ".msi"
        );
        assert_eq!(
            staged_package_suffix("https://example.com/Chro-setup.exe").unwrap(),
            ".exe"
        );
        assert!(staged_package_suffix("https://example.com/update.zip").is_err());
    }

    #[test]
    fn package_version_must_match_the_signed_manifest_version() {
        assert!(ensure_expected_version("v0.1.48", "0.1.48").is_ok());
        assert!(ensure_expected_version("0.1.48", "0.1.47").is_err());
        assert!(ensure_expected_version("not-semver", "0.1.48").is_err());
    }

    #[test]
    fn compiled_update_endpoint_is_https_and_repository_scoped() {
        let endpoint = default_endpoint("darwin-aarch64").unwrap();
        assert_eq!(
            endpoint,
            "https://github.com/n-asuy/chro/releases/latest/download/latest-darwin-aarch64.json"
        );
        assert!(validate_update_repository("n-asuy/chro").is_ok());
        assert!(validate_update_repository("owner/repository/extra").is_err());
        assert!(validate_update_repository("owner/../repository").is_err());
        assert!(validate_update_repository("https://example.com/repo").is_err());
    }

    #[tokio::test]
    async fn manifest_transport_enforces_status_size_target_and_semver() {
        let manifest = br#"{"version":"0.1.48","notes":"Ship","url":"https://example.com/chro.tar.gz","signature":"sig"}"#
            .to_vec();
        let endpoint = serve_once("200 OK", manifest.clone(), None, "latest.json").await;
        let release = fetch_update_manifest(&endpoint, "darwin-aarch64", "0.1.47")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(release.version, "0.1.48");
        assert_eq!(release.release_notes.as_deref(), Some("Ship"));

        let endpoint = serve_once("200 OK", manifest, None, "latest.json").await;
        assert!(fetch_update_manifest(&endpoint, "darwin-aarch64", "0.1.48")
            .await
            .unwrap()
            .is_none());

        let endpoint = serve_once("503 Service Unavailable", Vec::new(), None, "latest.json").await;
        assert_eq!(
            fetch_update_manifest(&endpoint, "darwin-aarch64", "0.1.47")
                .await
                .unwrap_err(),
            "Update check failed with 503 Service Unavailable."
        );

        let endpoint = serve_once(
            "200 OK",
            Vec::new(),
            Some(MAX_MANIFEST_BYTES + 1),
            "latest.json",
        )
        .await;
        assert_eq!(
            fetch_update_manifest(&endpoint, "darwin-aarch64", "0.1.47")
                .await
                .unwrap_err(),
            "The update manifest is unexpectedly large."
        );
    }

    #[tokio::test]
    async fn signed_manifest_controls_can_yank_or_roll_back_a_release() {
        let disabled = br#"{"version":"9.9.9","url":"https://example.com/bad.tar.gz","signature":"sig","disabled":true}"#
            .to_vec();
        let endpoint = serve_once("200 OK", disabled, None, "latest.json").await;
        assert!(fetch_update_manifest(&endpoint, "darwin-aarch64", "0.1.47")
            .await
            .unwrap()
            .is_none());

        let rollback = br#"{"version":"0.1.46","url":"https://example.com/good.tar.gz","signature":"sig","allowDowngrade":true}"#
            .to_vec();
        let endpoint = serve_once("200 OK", rollback, None, "latest.json").await;
        let release = fetch_update_manifest(&endpoint, "darwin-aarch64", "0.1.47")
            .await
            .unwrap()
            .expect("signed emergency rollback should be offered");
        assert_eq!(release.version, "0.1.46");
        assert!(release.allow_downgrade);
    }

    #[tokio::test]
    async fn package_transport_reports_progress_before_rejecting_a_bad_signature() {
        let package = vec![0x5a; 64 * 1024];
        let endpoint = serve_once("200 OK", package.clone(), None, "Chro-0.1.48.msi").await;
        let release = UpdateRelease {
            version: "0.1.48".into(),
            release_notes: None,
            download_url: endpoint,
            signature: invalid_prehashed_signature_for_compiled_key(),
            disabled: false,
            allow_downgrade: false,
        };
        let mut progress = Vec::new();
        let error = download_and_stage(&release, |downloaded, total| {
            progress.push((downloaded, total));
        })
        .await
        .unwrap_err();
        assert_eq!(
            error,
            "The downloaded update failed signature validation. Reinstall from the latest DMG."
        );
        assert_eq!(
            progress.last(),
            Some(&(package.len() as u64, Some(package.len() as u64)))
        );
    }
}
