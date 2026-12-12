#!/usr/bin/env bash
# The workspace gate: Clippy and tests for the host, then Clippy for each
# target named as an argument, built with that platform's cross toolchain
# (zig with the macOS SDK at $SDKROOT for Apple targets, cargo-xwin for MSVC).
# A runner without those toolchains names no targets.
#
#   scripts/ci-rust-workspace.sh [--cross-only] [aarch64-apple-darwin] [x86_64-pc-windows-msvc] [aarch64-apple-ios]
# iOS runs on macOS with the iPhoneOS SDK in SDKROOT and lints only package ios.
set -euo pipefail

if [ "${1:-}" = --cross-only ]; then
  shift
else
  cargo clippy --locked --workspace --all-targets -- -D warnings
  cargo test --locked --workspace --all-targets
fi

for target in "$@"; do
  packages=(--workspace)
  case $target in
    aarch64-apple-ios) cross=(cargo); packages=(-p ios) ;;
    *-apple-darwin) cross=(cargo-zigbuild) ;;
    *-pc-windows-msvc) cross=(cargo xwin) ;;
    *) echo "no cross toolchain for $target" >&2; exit 2 ;;
  esac
  echo "::group::Clippy for $target"
  "${cross[@]}" clippy --locked "${packages[@]}" --all-targets --target "$target" -- -D warnings
  echo "::endgroup::"
done
