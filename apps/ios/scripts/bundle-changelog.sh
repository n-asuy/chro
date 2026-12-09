#!/usr/bin/env bash
# Bundles the repo's CHANGELOG.md and the chro release version (apps/desktop/Cargo.toml)
# into the app, the way the desktop bakes them into its build: the release notes screen and
# the version chip read them from the bundle, so they can never drift from what was built.
#
#   apps/ios/scripts/bundle-changelog.sh
#
# Runs before every app build (project.yml preBuildScripts); a file is rewritten only when its
# content changed, so an unchanged checkout neither dirties the tree nor re-copies the bundle.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
out="$here/../ChroMobile/Resources/Release"
mkdir -p "$out"
version="$(python3 "$here/release-version.py")"
# Replace through the same directory so an interrupted build cannot leave a partial file.
staged="$(mktemp "$out/.release.XXXXXX")"
trap 'rm -f "$staged"' EXIT
if ! cmp -s "$repo/CHANGELOG.md" "$out/CHANGELOG.md"; then
  cp -p "$repo/CHANGELOG.md" "$staged"
  if [ -f "$out/CHANGELOG.md" ]; then
    chmod "$(stat -f '%Lp' "$out/CHANGELOG.md")" "$staged"
  fi
  mv -f "$staged" "$out/CHANGELOG.md"
fi
release="$(printf '{"version":"%s"}' "$version")"
if [ "$(cat "$out/chro-release.json" 2>/dev/null)" != "$release" ]; then
  printf '%s\n' "$release" > "$staged"
  if [ -f "$out/chro-release.json" ]; then
    chmod "$(stat -f '%Lp' "$out/chro-release.json")" "$staged"
  else
    chmod 644 "$staged"
  fi
  mv -f "$staged" "$out/chro-release.json"
fi
