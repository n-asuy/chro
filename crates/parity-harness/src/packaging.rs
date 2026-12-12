//! Repository packaging policy, run by `parity-harness check`.
use anyhow::{Context, Result};
use std::path::Path;

pub fn check(root: &Path) -> Result<()> {
    let read = |path: &str| {
        let path = root.join(path);
        std::fs::read_to_string(&path)
            .with_context(|| format!("read packaging policy input {}", path.display()))
    };
    let app_manifest = read("apps/desktop/Cargo.toml")?;
    let ci_workflow = read(".github/workflows/check.yml")?;
    let ci_rust_gate = read("scripts/ci-rust-workspace.sh")?;
    let macos_package_script = read("scripts/package-macos.sh")?;
    let macos_bundle_check = read("scripts/check-macos-bundle.sh")?;
    let release_workflow = read(".github/workflows/desktop-release.yml")?;
    let windows_package_script = read("scripts/package-windows.ps1")?;
    let windows_signature_check = read("scripts/verify-windows-signature.ps1")?;
    let windows_installer = read("apps/desktop/packaging/windows-installer.nsi")?;
    let entitlements = read("apps/desktop/packaging/entitlements.plist")?;

    anyhow::ensure!(windows_package_script.contains("windows-installer.nsi"));
    for required in [
        "RequestExecutionLevel admin",
        "SetShellVarContext all",
        "WriteRegStr HKLM \"Software\\Classes\\chro\"",
        "URL Protocol",
        "chro-gpui.exe",
        "%1",
        "DeleteRegKey HKLM \"Software\\Classes\\chro\"",
        "AppUserModelId\\com.chro-ai.desktop",
        "!uninstfinalize",
    ] {
        anyhow::ensure!(
            windows_installer.contains(required),
            "Windows installer is missing {required}"
        );
    }

    for required in [
        "packaging/generated/icon.ico",
        "packaging/generated/icon.icns",
        "resources = [\"bundle-resources/*\"]",
    ] {
        anyhow::ensure!(
            app_manifest.contains(required),
            "app bundle metadata is missing {required}"
        );
    }
    for required in [
        "cd \"$repo_root/apps/desktop\"",
        "bundle_resources/LICENSE.md",
        "cargo build --locked --release --target \"$target\" -p app -p cli",
        "Contents/MacOS/chro",
        "--format osx",
    ] {
        anyhow::ensure!(
            macos_package_script.contains(required),
            "macOS package script is missing {required}"
        );
    }
    for required in [
        "cargo build --locked --release --target $Target -p app -p cli",
        "Copy-Item $App (Join-Path $Payload \"chro-gpui.exe\")",
        "Copy-Item $Cli (Join-Path $Payload \"chro.exe\")",
        "Join-Path $Payload \"LICENSE.md\"",
        "Join-Path $Payload \"THIRD_PARTY_NOTICES.md\"",
        "& 7z x",
        "verify-windows-signature.ps1",
        "Assert-WindowsSignature",
        "sign-windows.ps1",
        "check-windows-binary",
        "--desktop-resources",
        "-p parity-harness",
    ] {
        anyhow::ensure!(
            windows_package_script.contains(required),
            "Windows package script is missing {required}"
        );
    }
    let mac_cli_sign = macos_package_script
        .find("--sign \"$APPLE_SIGNING_IDENTITY\" \"$app/Contents/MacOS/chro\"")
        .context("macOS CLI signing step")?;
    let mac_outer_sign = macos_package_script[mac_cli_sign..]
        .find("--sign \"$APPLE_SIGNING_IDENTITY\" \"$app\"")
        .map(|offset| mac_cli_sign + offset)
        .context("macOS outer signing step")?;
    anyhow::ensure!(mac_cli_sign < mac_outer_sign);
    anyhow::ensure!(!macos_package_script.contains("codesign --force --deep"));

    let windows_sign = windows_package_script
        .find("& (Join-Path $PSScriptRoot \"sign-windows.ps1\") (Join-Path $Payload $Binary)")
        .context("Windows payload Authenticode signing step")?;
    let windows_bundle = windows_package_script
        .find("& makensis")
        .context("Windows installer compilation step")?;
    let windows_installer_sign = windows_package_script
        .find("& (Join-Path $PSScriptRoot \"sign-windows.ps1\") $Destination")
        .context("Windows installer Authenticode signing step")?;
    anyhow::ensure!(windows_sign < windows_bundle);
    anyhow::ensure!(windows_bundle < windows_installer_sign);

    anyhow::ensure!(!macos_package_script.contains("prepare-hardened-sidecar.sh"));
    anyhow::ensure!(
        windows_signature_check.contains("Get-AuthenticodeSignature"),
        "Windows signature check is missing Get-AuthenticodeSignature"
    );
    anyhow::ensure!(!windows_package_script.contains("chro-server-hardening.patch"));
    anyhow::ensure!(!release_workflow.contains("Check out pinned chro-origin"));
    anyhow::ensure!(app_manifest.contains("chro-server.workspace = true"));
    anyhow::ensure!(
        !entitlements.contains("disable-library-validation"),
        "unused library-validation bypass must not ship"
    );

    for required in [
        "runs-on: windows-latest",
        "bash scripts/ci-rust-workspace.sh",
    ] {
        anyhow::ensure!(ci_workflow.contains(required), "CI is missing {required}");
    }
    for required in [
        "cargo clippy --locked --workspace --all-targets -- -D warnings",
        "cargo test --locked --workspace --all-targets",
    ] {
        anyhow::ensure!(
            ci_rust_gate.contains(required),
            "CI workspace gate is missing {required}"
        );
    }
    // The Windows test build and Clippy both type-check every target; a
    // separate cargo check would add another metadata pass, not coverage.
    // Git for Windows can check the workflow out with CRLF line endings.
    {
        let workflow = &ci_workflow;
        let windows = workflow
            .lines()
            .skip_while(|line| *line != "  windows:")
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n");
        for required in [
            "python scripts/ci-workspace.py build",
            "python scripts/ci-workspace.py lint",
            "python scripts/ci-workspace.py test",
            "CARGO_BUILD_WARNINGS: deny",
            "actions/cache/restore@v4",
            "actions/cache/save@v4",
            "if: always() && steps.compiler.outcome == 'success'",
            "timeout-minutes:",
        ] {
            anyhow::ensure!(
                windows.contains(required),
                "Windows CI is missing {required}"
            );
        }
    }
    let driver = std::fs::read_to_string(root.join("scripts/ci-workspace.py"))
        .context("read scripts/ci-workspace.py")?;
    for required in [
        "\"clippy\" if phase == \"lint\" else \"test\"",
        "\"--locked\", \"--workspace\", \"--all-targets\", \"--profile\", \"ci\"",
        "command.append(\"--no-run\")",
        "\"CARGO_BUILD_WARNINGS\": \"deny\"",
        "return result.returncode",
    ] {
        anyhow::ensure!(driver.contains(required), "CI driver is missing {required}");
    }
    for required in [
        "CFBundleExecutable",
        "Contents/MacOS/$executable",
        "Contents/MacOS/chro",
        "test -x \"$binary\"",
        "lipo -archs \"$binary\"",
    ] {
        anyhow::ensure!(
            macos_bundle_check.contains(required),
            "bundle check is missing {required}"
        );
    }
    for required in [
        "arch: x86_64",
        "arch: aarch64",
        "name: Windows x86_64",
        "uses: ./.github/actions/setup-artifact-signing",
        "run: ./scripts/package-windows.ps1",
        "notarytool submit",
        "stapler staple",
        "stapler validate",
        "spctl --assess",
        "bash scripts/sign-updater.sh",
        "minisign -Vm",
        "updater-public-key.pub.b64",
        "target: x86_64-apple-darwin",
        "CHRO_RELEASE_TARGET: ${{ matrix.target }}",
        "bash scripts/check-macos-bundle.sh \"$app\" \"$expected_arch\"",
        "latest-$target.json",
        "latest-$target.json.minisig",
        "needs: [macos, windows]",
    ] {
        anyhow::ensure!(
            release_workflow.contains(required),
            "release workflow is missing {required}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaging_policy_rejects_missing_native_gates() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/packaging");
        let fixture = tempfile::tempdir().unwrap();
        for path in [
            "apps/desktop/Cargo.toml",
            ".github/workflows/check.yml",
            "scripts/ci-rust-workspace.sh",
            "scripts/package-macos.sh",
            "scripts/check-macos-bundle.sh",
            ".github/workflows/desktop-release.yml",
            "scripts/package-windows.ps1",
            "scripts/verify-windows-signature.ps1",
            "apps/desktop/packaging/windows-installer.nsi",
            "apps/desktop/packaging/entitlements.plist",
            "scripts/ci-workspace.py",
        ] {
            let target = fixture.path().join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(checkout.join(path), target).unwrap();
        }
        check(fixture.path()).unwrap();
        // A normal checkout's packaging/current-contract gate needs no private
        // Tauri-era plan, ledger, source checkout or baseline files.
        crate::check(fixture.path().to_path_buf()).unwrap();
        for (case, file, gate) in [
            (
                "Windows runner",
                ".github/workflows/check.yml",
                "runs-on: windows-latest",
            ),
            (
                "workspace gate",
                ".github/workflows/check.yml",
                "bash scripts/ci-rust-workspace.sh",
            ),
            (
                "workspace tests",
                "scripts/ci-rust-workspace.sh",
                "cargo test --locked --workspace --all-targets",
            ),
            (
                "workspace lint",
                "scripts/ci-rust-workspace.sh",
                "cargo clippy --locked --workspace --all-targets -- -D warnings",
            ),
            (
                "Windows signature check",
                "scripts/verify-windows-signature.ps1",
                "Get-AuthenticodeSignature",
            ),
            (
                "Windows signature verification",
                "scripts/package-windows.ps1",
                "Assert-WindowsSignature",
            ),
            (
                "macOS notarization",
                ".github/workflows/desktop-release.yml",
                "notarytool submit",
            ),
            (
                "Windows signing",
                ".github/workflows/desktop-release.yml",
                "uses: ./.github/actions/setup-artifact-signing",
            ),
        ] {
            let path = fixture.path().join(file);
            let original = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, original.replace(gate, "removed gate")).unwrap();
            let failure = check(fixture.path()).expect_err(case);
            assert!(failure.to_string().contains(gate), "{case}: {failure:#}");
            std::fs::write(path, original).unwrap();
        }
    }
}
