#!/usr/bin/env bash
set -euo pipefail
bundle_path=$1
expected_arch=$2
executable=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$bundle_path/Contents/Info.plist")
case "$executable" in
  ''|.|..|*/*) echo 'Invalid bundle executable name' >&2; exit 1 ;;
esac
for binary in "$bundle_path/Contents/MacOS/$executable" "$bundle_path/Contents/MacOS/chro"; do
  test -x "$binary"
  test "$(lipo -archs "$binary")" = "$expected_arch"
done
