use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

pub const SERVER_IDENTITY_ENV: &str = "CHRO_GPUI_SERVER_IDENTITY";
pub use backend_protocol::identity::{
    IdentityPolicy, ServerIdentityManifest, VerifiedServerIdentity,
};

pub fn manifest_path_for(binary: &Path) -> Result<PathBuf> {
    if let Ok(path) = std::env::var(SERVER_IDENTITY_ENV) {
        return Ok(PathBuf::from(path));
    }
    let file_name = binary
        .file_name()
        .and_then(|name| name.to_str())
        .context("backend binary has no UTF-8 file name")?;
    let adjacent = binary.with_file_name(format!("{file_name}.identity.json"));
    if adjacent.is_file() {
        return Ok(adjacent);
    }
    if let Some(packaged) = packaged_manifest_path(binary, file_name) {
        if packaged.is_file() {
            return Ok(packaged);
        }
    }
    Ok(adjacent)
}

fn packaged_manifest_path(binary: &Path, file_name: &str) -> Option<PathBuf> {
    let contents = binary.parent()?.parent()?;
    Some(
        contents
            .join("Resources")
            .join("bundle-resources")
            .join(format!("{file_name}.identity.json")),
    )
}

pub fn verify_server_binary(
    binary: &Path,
    policy: IdentityPolicy,
) -> Result<Option<VerifiedServerIdentity>> {
    if policy == IdentityPolicy::UnverifiedTestFixture {
        return Ok(None);
    }

    let manifest_path = manifest_path_for(binary)?;
    // Manifests attest an optional packaged binary. Protocol admission is
    // always checked on the authenticated running server, embedded or external.
    if !manifest_path.exists() && std::env::var_os(SERVER_IDENTITY_ENV).is_none() {
        return Ok(None);
    }
    let manifest_bytes = std::fs::read(&manifest_path).with_context(|| {
        format!(
            "could not read backend identity manifest: {}",
            manifest_path.display()
        )
    })?;
    let manifest: ServerIdentityManifest =
        serde_json::from_slice(&manifest_bytes).with_context(|| {
            format!(
                "decode backend identity manifest {}",
                manifest_path.display()
            )
        })?;
    if manifest.schema_version != 1 {
        bail!(
            "backend identity schema {} is unsupported",
            manifest.schema_version
        );
    }
    if manifest.contract_revision != server_contract::CONTRACT_REV {
        bail!(
            "backend contract mismatch: expected {}, got {}",
            server_contract::CONTRACT_REV,
            manifest.contract_revision
        );
    }

    let binary_sha256 = sha256_file(binary)?;
    if manifest.binary_sha256 != binary_sha256 {
        bail!(
            "backend binary checksum mismatch for {}: manifest has {}, actual is {}",
            binary.display(),
            manifest.binary_sha256,
            binary_sha256
        );
    }
    let reported_version = query_server_version(binary)?;
    if reported_version != manifest.server_version {
        bail!(
            "backend --version mismatch: identity has {}, binary reports {}",
            manifest.server_version,
            reported_version
        );
    }

    Ok(Some(VerifiedServerIdentity {
        manifest_path,
        source_commit: manifest.source_commit,
        server_version: manifest.server_version,
        contract_revision: manifest.contract_revision,
        contract_fingerprint_sha256: manifest.contract_fingerprint_sha256,
        binary_sha256,
    }))
}

pub fn query_server_version(binary: &Path) -> Result<String> {
    let output = ::process::std_command(binary)
        .arg("--version")
        .output()
        .with_context(|| format!("run {} --version", binary.display()))?;
    if !output.status.success() {
        bail!(
            "{} --version failed: {}",
            binary.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8(output.stdout).context("backend --version is not UTF-8")?;
    let version = stdout
        .split_whitespace()
        .last()
        .context("backend --version returned no version token")?;
    Ok(version.trim_start_matches('v').to_string())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .with_context(|| format!("read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(&mut output, "{byte:02x}").expect("write to String");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn verified_fixture() -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("chro-server");
        std::fs::write(
            &binary,
            format!("#!/bin/sh\nprintf 'chro {}\\n'\n", "0.1.999".to_owned()),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).unwrap();

        let manifest = ServerIdentityManifest {
            schema_version: 1,
            source_commit: "a-current-source-commit".into(),
            server_version: "0.1.999".to_owned(),
            contract_revision: server_contract::CONTRACT_REV.into(),
            contract_fingerprint_sha256: "not-a-version-whitelist".into(),
            binary_sha256: sha256_file(&binary).unwrap(),
        };
        std::fs::write(
            binary.with_file_name("chro-server.identity.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        (directory, binary)
    }

    #[test]
    fn manifest_path_is_adjacent_to_the_binary() {
        assert_eq!(
            manifest_path_for(Path::new("/opt/chro/chro-server")).unwrap(),
            PathBuf::from("/opt/chro/chro-server.identity.json")
        );
    }

    #[test]
    fn macos_bundle_identity_is_resolved_from_resources_not_the_code_directory() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("Chro.app/Contents/MacOS/chro-server");
        let identity = directory
            .path()
            .join("Chro.app/Contents/Resources/bundle-resources/chro-server.identity.json");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::create_dir_all(identity.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"server").unwrap();
        std::fs::write(&identity, b"{}").unwrap();

        assert_eq!(manifest_path_for(&binary).unwrap(), identity);
    }

    #[test]
    fn test_fixture_policy_does_not_require_a_manifest() {
        assert_eq!(
            verify_server_binary(
                Path::new("/path/that/does/not/exist"),
                IdentityPolicy::UnverifiedTestFixture
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn sha256_matches_a_known_vector() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(temp.path(), b"abc").unwrap();
        assert_eq!(
            sha256_file(temp.path()).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(unix)]
    #[test]
    fn compatible_policy_accepts_current_contract_from_any_release() {
        let (_directory, binary) = verified_fixture();
        let identity = verify_server_binary(&binary, IdentityPolicy::CompatibleContract)
            .unwrap()
            .unwrap();
        assert_eq!(identity.binary_sha256, sha256_file(&binary).unwrap());
        assert_eq!(identity.server_version, "0.1.999");
    }

    #[cfg(unix)]
    #[test]
    fn compatible_policy_accepts_a_different_source_revision() {
        let (_directory, binary) = verified_fixture();
        let manifest_path = binary.with_file_name("chro-server.identity.json");
        let mut manifest: ServerIdentityManifest =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        manifest.source_commit = "0000000000000000000000000000000000000000".into();
        std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

        assert!(
            verify_server_binary(&binary, IdentityPolicy::CompatibleContract)
                .unwrap()
                .is_some()
        );
    }

    #[cfg(unix)]
    #[test]
    fn compatible_policy_rejects_a_modified_executable() {
        let (_directory, binary) = verified_fixture();
        std::fs::write(&binary, "#!/bin/sh\nprintf 'chro 0.1.999\\n'\n# changed\n").unwrap();

        let error = verify_server_binary(&binary, IdentityPolicy::CompatibleContract).unwrap_err();
        assert!(error.to_string().contains("binary checksum mismatch"));
    }
}
