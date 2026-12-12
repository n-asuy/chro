# Packaging policy regression inputs

These are complete packaging policy inputs from chro-rs `aff686d1`, adapted
for `apps/desktop`, its local `packaging/` directory, and this repository's
`check.yml` and `desktop-release.yml` workflow names. The upstream-audit gate
and its credential requirement were removed. Since 2026-12-09 the workspace
gate runs through `scripts/ci-rust-workspace.sh` and Windows packaging checks
signatures through `scripts/verify-windows-signature.ps1`, and the release
signs Windows builds through Azure Artifact Signing and updater files through `scripts/sign-updater.sh`, as in the repository. The snapshots are read as text
by the packaging policy regression test; they are never executed.

The test copies these inputs to a temporary repository and verifies that
removing a native gate is rejected. This keeps the test independent of
concurrent changes to release tooling. `parity-harness check` still reads the
actual repository workflows and scripts, so passing the regression test does
not certify the current checkout's release configuration.
