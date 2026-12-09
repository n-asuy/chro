# Chro release packaging

The committed base64 files are byte-for-byte copies of the pinned original
application icons. `../../../scripts/prepare-bundle-assets.sh` decodes them and verifies
their SHA-256 digests before `cargo-bundle` reads them.

`../../../scripts/package-macos.sh` builds the self-contained GPUI app and CLI. The
backend source is a workspace dependency compiled into the signed app binary;
the app re-executes itself in a private headless mode instead of shipping a
second server executable. The script applies the least-privilege entitlements
when `APPLE_SIGNING_IDENTITY` is set and emits the updater tarball in `dist/`.
Use the full Developer ID Application identity, including its ten-character
Team ID. Packaging embeds that public team identifier for runtime credential
eligibility checks; unsigned packaging leaves shared credentials disabled.

The release workflow requires the repository SSH key plus the platform signing
and notarization secrets. Update packages are signed with the minisign private
key corresponding to the public key embedded in `apps/desktop/src/updater.rs`.
