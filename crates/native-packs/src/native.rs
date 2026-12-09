//! Native-library admission. Content verification alone is insufficient: the
//! platform signature must also bind executable code to the running publisher.
use crate::{Kind, VerifiedArtifact};
use anyhow::{ensure, Result};

pub struct Library {
    library: libloading::Library,
    _artifact: VerifiedArtifact,
}
impl Library {
    /// Verify the held file again, validate its native signature, then map that
    /// descriptor. Only native artifacts can be loaded; models are data.
    pub fn open(artifact: VerifiedArtifact) -> Result<Self> {
        ensure!(
            matches!(artifact.metadata().kind, Kind::Syntax | Kind::SpeechEngine),
            "A data pack is not executable"
        );
        artifact.verify_again()?;
        let path = platform::admit(&artifact)?;
        // SAFETY: authenticated inventory, full held-file digest, matching
        // publisher signature and platform library validation precede loading.
        let library = unsafe { platform::map(&path) }?;
        Ok(Self {
            library,
            _artifact: artifact,
        })
    }

    /// # Safety
    /// `T` must exactly match the versioned C ABI of the trusted pack symbol.
    /// Borrowing the result keeps its backing library and verified file alive.
    pub unsafe fn symbol<T>(&self, name: &[u8]) -> Result<libloading::Symbol<'_, T>> {
        Ok(unsafe { self.library.get(name) }?)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use core_foundation::{
        array::CFArray,
        base::{CFType, TCFType},
        boolean::CFBoolean,
        dictionary::{CFDictionary, CFDictionaryRef},
        number::CFNumber,
        string::{CFString, CFStringRef},
        url::CFURL,
    };
    use security_framework::{
        certificate::SecCertificate,
        os::macos::code_signing::{Flags, SecCode, SecRequirement, SecStaticCode},
    };
    use security_framework_sys::code_signing::SecStaticCodeRef;
    use std::{
        os::fd::AsRawFd,
        path::{Path, PathBuf},
    };
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecCodeCopySigningInformation(
            code: SecStaticCodeRef,
            flags: u32,
            info: *mut CFDictionaryRef,
        ) -> i32;
        static kSecCodeInfoTeamIdentifier: CFStringRef;
        static kSecCodeInfoFlags: CFStringRef;
        static kSecCodeInfoEntitlementsDict: CFStringRef;
        static kSecCodeInfoCertificates: CFStringRef;
    }

    type SigningInformation = CFDictionary<CFString, CFType>;

    // Call only after successful validity checking. Security accepts a dynamic
    // Code object here too and resolves its static signing information.
    fn signing_information(code: SecStaticCodeRef) -> Result<SigningInformation> {
        let mut raw = std::ptr::null();
        // Only public code-signature metadata is inspected; no keychain API.
        let status = unsafe { SecCodeCopySigningInformation(code, 1 << 1, &mut raw) };
        ensure!(
            status == 0 && !raw.is_null(),
            "Cannot inspect native code signature"
        );
        Ok(unsafe { SigningInformation::wrap_under_create_rule(raw) })
    }

    fn signing_leaf(info: &SigningInformation) -> Result<Vec<u8>> {
        let key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoCertificates) };
        let chain = info
            .find(&key)
            .and_then(|value| value.downcast::<CFArray>())
            .ok_or_else(|| anyhow::anyhow!("Native code has no signing certificate chain"))?;
        // Check each object's type before treating it as a SecCertificate. Only
        // the first certificate is the signing leaf; a later chain match is not
        // an identity match. The chain may legitimately use other intermediates.
        let objects =
            unsafe { CFArray::<CFType>::wrap_under_get_rule(chain.as_concrete_TypeRef()) };
        let certificate = objects
            .get(0)
            .and_then(|value| value.downcast::<SecCertificate>())
            .ok_or_else(|| anyhow::anyhow!("Native code has no signing leaf certificate"))?;
        let der = certificate.to_der();
        ensure!(!der.is_empty(), "Native signing certificate is empty");
        Ok(der)
    }

    fn require_matching_leaf(
        host: &SigningInformation,
        candidate: &SigningInformation,
    ) -> Result<()> {
        ensure!(
            signing_leaf(host)? == signing_leaf(candidate)?,
            "Native pack signing certificate differs from the running application"
        );
        Ok(())
    }

    pub(super) fn admit(artifact: &VerifiedArtifact) -> Result<PathBuf> {
        let code = SecCode::for_self(Flags::NONE)?;
        let flags = Flags::STRICT_VALIDATE | Flags::NO_NETWORK_ACCESS;
        let apple_anchor: SecRequirement = "anchor apple generic".parse()?;
        // Do not make trust decisions from potentially partial/corrupt metadata.
        code.check_validity(flags, &apple_anchor)?;
        let info = signing_information(code.as_CFTypeRef() as SecStaticCodeRef)?;
        let flag_key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoFlags) };
        let signature_flags = info
            .find(&flag_key)
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|v| v.to_i64())
            .unwrap_or(0);
        ensure!(
            signature_flags & 0x10000 != 0 && signature_flags & 2 == 0,
            "Native packs require a hardened signed host"
        );
        let entitlement_key =
            unsafe { CFString::wrap_under_get_rule(kSecCodeInfoEntitlementsDict) };
        if let Some(entitlements) = info
            .find(&entitlement_key)
            .and_then(|v| v.downcast::<CFDictionary>())
        {
            let entitlements = unsafe {
                CFDictionary::<CFString, CFType>::wrap_under_get_rule(
                    entitlements.as_concrete_TypeRef(),
                )
            };
            let disabled = entitlements
                .find(CFString::new(
                    "com.apple.security.cs.disable-library-validation",
                ))
                .and_then(|v| v.downcast::<CFBoolean>())
                .is_some_and(|v| v == CFBoolean::true_value());
            ensure!(!disabled, "Native library validation must remain enabled");
        }
        let key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoTeamIdentifier) };
        let team = info
            .find(&key)
            .and_then(|v| v.downcast::<CFString>())
            .map(|v| v.to_string())
            .ok_or_else(|| anyhow::anyhow!("Native packs require a signed release host"))?;
        ensure!(
            team.len() == 10
                && team
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
            "Invalid publisher team"
        );
        let requirement: SecRequirement =
            format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\"")
                .parse()?;
        code.check_validity(flags, &requirement)?;
        // Loading through the held descriptor avoids a pathname replacement
        // between hashing/signature validation and mapping the native image.
        let path = PathBuf::from(format!("/dev/fd/{}", artifact.file.as_raw_fd()));
        let url = CFURL::from_path(&path, false)
            .ok_or_else(|| anyhow::anyhow!("Invalid library descriptor URL"))?;
        let candidate = SecStaticCode::from_path(&url, Flags::NONE)?;
        candidate.check_validity(flags, &requirement)?;
        let candidate_info = signing_information(candidate.as_concrete_TypeRef())?;
        require_matching_leaf(&info, &candidate_info)?;
        Ok(path)
    }
    pub(super) unsafe fn map(path: &Path) -> Result<libloading::Library> {
        Ok(unsafe { libloading::Library::new(path) }?)
    }

    #[cfg(test)]
    #[test]
    fn held_descriptor_paths_support_native_signature_validation() {
        // This checks path/descriptor handling with this ad-hoc test image.
        // It does not relax production hardened-host or publisher admission.
        let executable = std::env::current_exe().unwrap();
        let file = std::fs::File::open(&executable).unwrap();
        let descriptor = PathBuf::from(format!("/dev/fd/{}", file.as_raw_fd()));
        for path in [&executable, &descriptor] {
            let url = CFURL::from_path(path, false).unwrap();
            let code = SecStaticCode::from_path(&url, Flags::NONE).unwrap();
            let status = unsafe {
                security_framework_sys::code_signing::SecStaticCodeCheckValidity(
                    code.as_concrete_TypeRef(),
                    (Flags::STRICT_VALIDATE | Flags::NO_NETWORK_ACCESS).bits(),
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(
                status,
                0,
                "Cannot validate held image at {}",
                path.display()
            );
            // The same held path supports public signing metadata extraction.
            // This ad-hoc image still cannot satisfy production admission.
            signing_information(code.as_concrete_TypeRef()).unwrap();
        }
    }

    #[cfg(test)]
    mod certificate_tests {
        use super::*;
        use core_foundation::array::CFArray;
        use security_framework::certificate::SecCertificate;

        fn certificate(bytes: &[u8]) -> SecCertificate {
            SecCertificate::from_der(bytes).unwrap()
        }

        fn info(chain: Option<CFType>) -> CFDictionary<CFString, CFType> {
            let pairs = chain
                .map(|chain| {
                    let key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoCertificates) };
                    (key, chain)
                })
                .into_iter()
                .collect::<Vec<_>>();
            CFDictionary::from_CFType_pairs(&pairs)
        }

        fn chain(certificates: &[SecCertificate]) -> CFType {
            CFArray::from_CFTypes(certificates).as_CFType()
        }

        #[test]
        fn publisher_identity_is_the_leaf_not_the_whole_chain() {
            let first = certificate(include_bytes!("../tests/fixtures/signer-a.der"));
            let second = certificate(include_bytes!("../tests/fixtures/signer-b.der"));
            let host = info(Some(chain(&[first.clone(), second])));
            let candidate = info(Some(chain(&[first])));
            require_matching_leaf(&host, &candidate).unwrap();
        }

        #[test]
        fn matching_subject_or_later_chain_entry_cannot_replace_the_signing_leaf() {
            let first = certificate(include_bytes!("../tests/fixtures/signer-a.der"));
            let second = certificate(include_bytes!("../tests/fixtures/signer-b.der"));
            assert_eq!(first.subject_summary(), second.subject_summary());
            assert_ne!(first.to_der(), second.to_der());
            let host = info(Some(chain(std::slice::from_ref(&first))));
            for candidate in [
                info(Some(chain(std::slice::from_ref(&second)))),
                info(Some(chain(&[second, first]))),
            ] {
                assert!(require_matching_leaf(&host, &candidate).is_err());
            }
        }

        #[test]
        fn absent_or_malformed_certificate_metadata_cannot_authorize_loading() {
            let first = certificate(include_bytes!("../tests/fixtures/signer-a.der"));
            let valid = info(Some(chain(&[first])));
            let invalid = [
                info(None),
                info(Some(CFString::new("not an array").as_CFType())),
                info(Some(chain(&[]))),
                info(Some(
                    CFArray::from_CFTypes(&[CFString::new("not a certificate")]).as_CFType(),
                )),
            ];
            for invalid in invalid {
                assert!(require_matching_leaf(&valid, &invalid).is_err());
                assert!(require_matching_leaf(&invalid, &valid).is_err());
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::path::{Path, PathBuf};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    pub(super) fn admit(artifact: &VerifiedArtifact) -> Result<PathBuf> {
        let mut buffer = vec![0_u16; 32768];
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        ensure!(
            length > 0 && (length as usize) < buffer.len(),
            "Cannot resolve trusted system directory"
        );
        let system = PathBuf::from(String::from_utf16(&buffer[..length as usize])?);
        // The verified file remains open without write/delete sharing throughout
        // certificate validation and LoadLibraryEx, preventing path replacement.
        let status=process::std_command(system.join("WindowsPowerShell/v1.0/powershell.exe"))
            .args(["-NoProfile","-NonInteractive","-Command",r#"
$ErrorActionPreference='Stop'
$hostSignature=Get-AuthenticodeSignature -LiteralPath $env:CHRO_NATIVE_PACK_HOST
$packSignature=Get-AuthenticodeSignature -LiteralPath $env:CHRO_NATIVE_PACK_CANDIDATE
if ($hostSignature.Status -ne 'Valid' -or $packSignature.Status -ne 'Valid') { exit 1 }
if (-not $hostSignature.SignerCertificate -or -not $packSignature.SignerCertificate) { exit 2 }
if ($hostSignature.SignerCertificate.Thumbprint -ne $packSignature.SignerCertificate.Thumbprint) { exit 3 }
exit 0
"#])
            .env("CHRO_NATIVE_PACK_HOST",std::env::current_exe()?)
            .env("CHRO_NATIVE_PACK_CANDIDATE",artifact.path())
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status()?;
        ensure!(status.success(), "Native pack publisher signature mismatch");
        Ok(artifact.path().into())
    }
    pub(super) unsafe fn map(path: &Path) -> Result<libloading::Library> {
        // Search only the library's verified directory and System32, never CWD
        // or an inherited agent PATH. Packs must be self-contained otherwise.
        Ok(
            unsafe { libloading::os::windows::Library::load_with_flags(path, 0x100 | 0x800) }?
                .into(),
        )
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;
    pub(super) fn admit(_artifact: &VerifiedArtifact) -> Result<std::path::PathBuf> {
        anyhow::bail!("Native code signing is supported on the desktop release platforms only")
    }
    pub(super) unsafe fn map(path: &std::path::Path) -> Result<libloading::Library> {
        Ok(unsafe { libloading::Library::new(path) }?)
    }
}
