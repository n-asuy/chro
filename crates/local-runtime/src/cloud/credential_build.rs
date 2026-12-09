//! Eligibility for the shared Cloud credential. All uncertainty fails closed.

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuildKind {
    Release,
    Development,
}

struct SigningEvidence {
    release_build: bool,
    trusted_signature: bool,
    identifier: String,
    team: String,
    bundle: PathBuf,
    temporary: bool,
    app_bundle: bool,
}

fn classify(evidence: Option<&SigningEvidence>, release_team: Option<&str>) -> BuildKind {
    if let (Some(code), Some(team)) = (evidence, release_team) {
        if !team.is_empty()
            && code.release_build
            && code.trusted_signature
            && code.app_bundle
            && code.identifier == "com.chro-ai.desktop"
            && code.team == team
            && code.bundle.extension().is_some_and(|ext| ext == "app")
            && !code.temporary
        {
            return BuildKind::Release;
        }
    }
    BuildKind::Development
}

pub(crate) fn current() -> BuildKind {
    // No runtime environment variable or launch argument can enable this.
    #[cfg(target_os = "macos")]
    {
        let team = option_env!("CHRO_RELEASE_TEAM_ID");
        let evidence = macos::evidence().ok();
        classify(evidence.as_ref(), team)
    }
    #[cfg(not(target_os = "macos"))]
    classify(None, None)
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use anyhow::{ensure, Context, Result};
    use core_foundation::{
        base::{CFType, TCFType},
        dictionary::{CFDictionary, CFDictionaryRef},
        number::CFNumber,
        string::{CFString, CFStringRef},
    };
    use security_framework::os::macos::code_signing::{
        Flags, SecCode, SecRequirement, SecStaticCode,
    };
    use security_framework_sys::code_signing::SecCodeRef;

    // These declarations are absent from security-framework-sys. Apple's API
    // explicitly accepts a dynamic SecCodeRef for signing-information lookup.
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecCodeCopySigningInformation(
            code: SecCodeRef,
            flags: u32,
            info: *mut CFDictionaryRef,
        ) -> i32;
        static kSecCodeInfoIdentifier: CFStringRef;
        static kSecCodeInfoTeamIdentifier: CFStringRef;
        static kSecCodeInfoPList: CFStringRef;
        static kSecCodeInfoFlags: CFStringRef;
    }

    fn value(info: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Result<CFType> {
        // System-owned, constant CFStrings have process lifetime.
        let key = unsafe { CFString::wrap_under_get_rule(key) };
        info.find(&key)
            .map(|v| (*v).clone())
            .context("Missing signing information")
    }

    pub(super) fn evidence() -> Result<SigningEvidence> {
        let code = SecCode::for_self(Flags::NONE)?;
        let requirement: SecRequirement =
            "anchor apple generic and identifier \"com.chro-ai.desktop\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists".parse()?;
        let flags = Flags::STRICT_VALIDATE | Flags::NO_NETWORK_ACCESS;
        code.check_validity(flags, &requirement)?;
        let url = code.path(Flags::NONE)?;
        // Validate the resource seal as well as the running executable.
        SecStaticCode::from_path(&url, Flags::NONE)?.check_validity(flags, &requirement)?;
        let bundle = std::fs::canonicalize(url.to_path().context("Code has no file path")?)?;
        ensure!(
            bundle.extension().is_some_and(|ext| ext == "app"),
            "Code is not an app bundle"
        );
        let mut raw = std::ptr::null();
        // The Copy API transfers ownership on success. No keychain API is used.
        let status =
            unsafe { SecCodeCopySigningInformation(code.as_concrete_TypeRef(), 1 << 1, &mut raw) };
        ensure!(
            status == 0 && !raw.is_null(),
            "Cannot inspect code signature: {status}"
        );
        let info = unsafe { CFDictionary::<CFString, CFType>::wrap_under_create_rule(raw) };
        let identifier = unsafe { value(&info, kSecCodeInfoIdentifier)? }
            .downcast::<CFString>()
            .context("Invalid signing identifier")?
            .to_string();
        let team = unsafe { value(&info, kSecCodeInfoTeamIdentifier)? }
            .downcast::<CFString>()
            .context("Invalid signing team")?
            .to_string();
        let signature_flags = unsafe { value(&info, kSecCodeInfoFlags)? }
            .downcast::<CFNumber>()
            .and_then(|v| v.to_i64())
            .context("Missing signature flags")?;
        ensure!(signature_flags & 2 == 0, "Ad-hoc signature");
        let plist = unsafe { value(&info, kSecCodeInfoPList)? }
            .downcast::<CFDictionary>()
            .context("Missing sealed bundle metadata")?;
        let plist = unsafe {
            CFDictionary::<CFString, CFType>::wrap_under_get_rule(plist.as_concrete_TypeRef())
        };
        let bundle_id = plist
            .find(CFString::new("CFBundleIdentifier"))
            .and_then(|v| v.downcast::<CFString>())
            .context("Missing bundle identifier")?;
        ensure!(bundle_id == identifier, "Bundle identifier mismatch");
        let temporary = [
            PathBuf::from("/private/tmp"),
            PathBuf::from("/private/var/tmp"),
            std::env::temp_dir(),
        ]
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .any(|p| bundle.starts_with(p));
        Ok(SigningEvidence {
            release_build: !cfg!(any(debug_assertions, test)),
            trusted_signature: true,
            identifier,
            team,
            app_bundle: bundle.is_dir(),
            bundle,
            temporary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> SigningEvidence {
        SigningEvidence {
            release_build: true,
            trusted_signature: true,
            identifier: "com.chro-ai.desktop".into(),
            team: "RELEASE123".into(),
            bundle: "/Applications/Chro.app".into(),
            temporary: false,
            app_bundle: true,
        }
    }

    #[test]
    fn release_requires_every_signature_and_bundle_condition() {
        assert_eq!(
            classify(Some(&release()), Some("RELEASE123")),
            BuildKind::Release
        );
        assert_eq!(classify(None, Some("RELEASE123")), BuildKind::Development);
        assert_eq!(classify(Some(&release()), None), BuildKind::Development);
        assert_eq!(classify(Some(&release()), Some("")), BuildKind::Development);
        assert_eq!(
            classify(Some(&release()), Some("OTHERTEAM1")),
            BuildKind::Development
        );
        for change in 0..8 {
            let mut evidence = release();
            match change {
                0 => evidence.release_build = false,
                1 => evidence.trusted_signature = false,
                2 => evidence.identifier = "com.example.app".into(),
                3 => evidence.team.clear(),
                4 => evidence.bundle = "/Applications/chro".into(),
                5 => evidence.temporary = true,
                6 => evidence.bundle = "/Applications/Fake.app/Contents/MacOS/chro".into(),
                7 => evidence.app_bundle = false,
                _ => unreachable!(),
            }
            assert_eq!(
                classify(Some(&evidence), Some("RELEASE123")),
                BuildKind::Development,
                "case {change}"
            );
        }
    }

    #[test]
    fn actual_test_binary_is_always_development() {
        assert_eq!(current(), BuildKind::Development);
        #[cfg(target_os = "macos")]
        assert!(macos::evidence().is_err());
    }
}
