#!/usr/bin/env bash
# Checks that an archive carries the chro release it was built from: the bundled
# chro-release.json equals the version in apps/desktop/Cargo.toml, and the bundled
# CHANGELOG.md has that version's section with at least one note, which is what the
# version chip and the release notes screen show. testflight.sh runs it before uploading.
#
#   apps/ios/scripts/verify-archive.sh <path to .xcarchive>
set -euo pipefail

fail() {
  echo "Archive check failed: $1" >&2
  exit 1
}

archive="${1:?usage: verify-archive.sh <path to .xcarchive>}"
repo="$(cd "$(dirname "$0")/../../.." && pwd)"
app="$archive/Products/Applications/Chro.app"
[ -d "$app" ] || fail "no app at $app"

expected="$(python3 "$repo/apps/ios/scripts/release-version.py")" \
  || fail "no version in apps/desktop/Cargo.toml"
bundled="$(plutil -extract version raw -o - "$app/chro-release.json")" \
  || fail "no version in the bundled chro-release.json"
[ "$bundled" = "$expected" ] \
  || fail "the bundled chro-release.json says $bundled, apps/desktop/Cargo.toml says $expected"

[ -f "$app/CHANGELOG.md" ] || fail "no CHANGELOG.md in the app"
awk -v heading="## $expected" '
  $0 == heading { in_section = 1; next }
  /^## / { in_section = 0 }
  in_section && /^[-*] / { notes++ }
  END { exit notes == 0 }
' "$app/CHANGELOG.md" || fail "the bundled CHANGELOG.md has no notes under \"## $expected\""

echo "Archive carries chro $expected and its release notes"
