# Chro release packaging

The committed base64 files are the application icons, written by the logo
generator. `../../../scripts/prepare-bundle-assets.sh` (macOS) and
`../../../scripts/package-windows.ps1` decode them before bundling.

`../../../scripts/package-macos.sh` builds the self-contained GPUI app and CLI. The
backend source is a workspace dependency compiled into the signed app binary;
the app re-executes itself in a private headless mode instead of shipping a
second server executable. The script applies the least-privilege entitlements
when `APPLE_SIGNING_IDENTITY` is set and emits the updater tarball in `dist/`.
Use the full Developer ID Application identity, including its ten-character
Team ID. Packaging embeds that public team identifier for runtime credential
eligibility checks; unsigned packaging leaves shared credentials disabled.

The release workflow requires the repository SSH key plus the platform signing
and notarization secrets. Update packages and manifests are signed by
`../../../scripts/sign-updater.sh` with the minisign key whose public half is
`updater-public-key.pub.b64`; CI passes it from the `TAURI_SIGNING_PRIVATE_KEY`
and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` secrets, the key every installed
version already trusts.
