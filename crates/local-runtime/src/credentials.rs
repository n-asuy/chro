//! Secrets this computer keeps in the OS keychain: the Cloud sign-in and the
//! API keys of remote hosts. Each kind has its own keychain service name, and
//! every name is scoped to the build and the profile so a development build or
//! an isolated profile never reads the release build's items.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cloud::credential_build::{self, BuildKind};

/// Where one secret lives: a keychain service and an account within it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CredentialIdentity {
    pub service: String,
    pub account: String,
}

impl CredentialIdentity {
    pub fn plugin(project: uuid::Uuid, plugin: &str, key: &str) -> Result<Self> {
        Self::current(&format!("chro-plugin-{project}"), format!("{plugin}.{key}"))
    }
    /// The identity of `account` under the service named `base`: `base` for a
    /// release build on the normal profile, `base-development` for any other
    /// build, and `-profile-<sha256 of the profile path>` appended for an
    /// explicit profile.
    pub(crate) fn scoped(
        base: &str,
        account: impl Into<String>,
        profile: Option<&Path>,
        classifier: &dyn Fn() -> BuildKind,
    ) -> Result<Self> {
        use sha2::{Digest, Sha256};
        let kind = match classifier() {
            BuildKind::Release => base.to_string(),
            BuildKind::Development => format!("{base}-development"),
        };
        let service = match profile {
            None => kind,
            Some(path) => {
                let digest =
                    Sha256::digest(normalized_profile(path)?.as_os_str().as_encoded_bytes());
                format!("{kind}-profile-{digest:x}")
            }
        };
        Ok(Self {
            service,
            account: account.into(),
        })
    }

    /// The identity for this process: its build and its profile.
    pub fn current(base: &str, account: impl Into<String>) -> Result<Self> {
        Self::scoped(
            base,
            account,
            settings::isolated_app_data_dir().as_deref(),
            &credential_build::current,
        )
    }

    fn entry(&self) -> Result<keyring::Entry> {
        tracing::debug!(service = %self.service, "opening credential entry");
        #[cfg(target_os = "macos")]
        audit_credential_entry(&self.service);
        Ok(keyring::Entry::new(&self.service, &self.account)?)
    }
}

/// Resolve existing symlinks before `..`, including in parents of a
/// not-yet-created profile, so the identity stays stable when that directory
/// is created and an alias cannot reach another profile's items. Errors never
/// fall back to the normal profile's items. OS path bytes are hashed without
/// lossy Unicode conversion.
fn normalized_profile(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => (),
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            component => {
                normalized.push(component.as_os_str());
                if matches!(component, std::path::Component::Normal(_)) {
                    match std::fs::canonicalize(&normalized) {
                        Ok(canonical) => normalized = canonical,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => {
                            return Err(error).context("Cannot resolve credential profile")
                        }
                    }
                }
            }
        }
    }
    Ok(normalized)
}

/// Emit an upper bound on native access attempts to the macOS unified log.
/// Only the non-secret service name is logged, never the account or secret.
#[cfg(target_os = "macos")]
pub(crate) fn audit_credential_entry(service: &str) -> bool {
    unsafe extern "C" {
        fn chro_log_credential_service(service: *const std::ffi::c_char) -> bool;
    }
    let service = std::ffi::CString::new(service).expect("credential service has no NUL bytes");
    // The C shim uses the public os_log macro and copies the public service
    // string synchronously. No account, secret, or private keychain data enters it.
    unsafe { chro_log_credential_service(service.as_ptr()) }
}

/// Where secrets are kept. The OS keychain in the app; tests pass their own.
pub trait CredentialStore: Send + Sync {
    fn load(&self, identity: &CredentialIdentity) -> Result<String>;
    fn save(&self, identity: &CredentialIdentity, secret: &str) -> Result<()>;
    /// Removing a secret that is not there succeeds.
    fn delete(&self, identity: &CredentialIdentity) -> Result<()>;
}

/// The OS keychain.
pub struct KeychainCredentials;

impl CredentialStore for KeychainCredentials {
    fn load(&self, identity: &CredentialIdentity) -> Result<String> {
        tracing::debug!(service = %identity.service, "loading credential");
        identity
            .entry()?
            .get_password()
            .context("No credential is saved in the OS keychain")
    }
    fn save(&self, identity: &CredentialIdentity, secret: &str) -> Result<()> {
        identity
            .entry()?
            .set_password(secret)
            .context("Cannot save the credential in the OS keychain")
    }
    fn delete(&self, identity: &CredentialIdentity) -> Result<()> {
        match identity.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_secret_kind_is_scoped_to_the_build_and_the_profile() {
        let release = || BuildKind::Release;
        let development = || BuildKind::Development;
        let host = |profile: Option<&Path>, kind: &dyn Fn() -> BuildKind| {
            CredentialIdentity::scoped("chro-remote-host", "host-id", profile, kind)
                .unwrap()
                .service
        };
        assert_eq!(host(None, &release), "chro-remote-host");
        assert_eq!(host(None, &development), "chro-remote-host-development");
        let profile = Path::new("/tmp/profile-a");
        assert!(host(Some(profile), &release).starts_with("chro-remote-host-profile-"));
        assert!(
            host(Some(profile), &development).starts_with("chro-remote-host-development-profile-")
        );
        assert_ne!(
            host(Some(profile), &development),
            host(Some(Path::new("/tmp/profile-b")), &development)
        );
        let identity =
            CredentialIdentity::scoped("chro-remote-host", "host-id", None, &release).unwrap();
        assert_eq!(identity.account, "host-id");
    }
}
