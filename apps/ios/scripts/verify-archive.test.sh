#!/usr/bin/env bash
# Tests the release check of an archive (verify-archive.sh) and its place in testflight.sh on
# fabricated archives. xcodegen and xcodebuild are stubs on PATH, so nothing is built, signed
# or sent and no App Store Connect key is needed.
#
#   apps/ios/scripts/verify-archive.test.sh
set -euo pipefail
source_scripts="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# Test the scripts without depending on another session's unfinished move or
# release notes. Production builds still require the actual desktop manifest.
repo="$work/repo"
scripts="$repo/apps/ios/scripts"
mkdir -p "$scripts" "$repo/apps/desktop"
cp -p "$source_scripts/"{release-version.py,bundle-changelog.sh,verify-archive.sh,testflight.sh} "$scripts/"
cat > "$repo/apps/desktop/Cargo.toml" <<'TOML'
[workspace.package]
version = "1.1.1"
[package]
name = "app"
version = '7.8.9' # The application release.
[dependencies.helper]
version = "9.9.9"
TOML
version="$(python3 "$scripts/release-version.py")"
[ "$version" = 7.8.9 ] || { echo "wrong Cargo package version: $version" >&2; exit 1; }
printf '# Changelog\n\n## %s\n\n- Change\n' "$version" > "$repo/CHANGELOG.md"
build_number="verify-archive-test-$$"
failures=0

# archive <path>: an archive as a correct build leaves it. The cases below then damage it.
archive() {
  local app="$1/Products/Applications/Chro.app"
  rm -rf "$1"
  mkdir -p "$app"
  printf '{"version":"%s"}\n' "$version" > "$app/chro-release.json"
  printf '# Changelog\n\n## 999.0.0\n\n- Later\n\n## %s\n\n- Change\n\n## 0.0.1\n\n- First\n' "$version" > "$app/CHANGELOG.md"
}

report() { # passed(true|false), name, output
  if [ "$1" = true ]; then
    echo "ok   $2"
  else
    echo "FAIL $2"
    printf '%s\n' "$3" | sed 's/^/     /'
    failures=$((failures + 1))
  fi
}

expect_pass() { # name
  local output
  if output="$("$scripts/verify-archive.sh" "$fixture" 2>&1)"; then
    report true "$1" ""
  else
    report false "$1" "$output"
  fi
}

expect_fail() { # name, fragment of the message
  local output
  if output="$("$scripts/verify-archive.sh" "$fixture" 2>&1)"; then
    report false "$1" "passed: $output"
  elif [[ "$output" == *"$2"* ]]; then
    report true "$1 ($output)" ""
  else
    report false "$1" "$output"
  fi
}

fixture="$work/Chro.xcarchive"
app="$fixture/Products/Applications/Chro.app"

"$scripts/bundle-changelog.sh"
release="$scripts/../ChroMobile/Resources/Release"
if [ "$(plutil -extract version raw -o - "$release/chro-release.json")" = "$version" ] \
  && cmp -s "$repo/CHANGELOG.md" "$release/CHANGELOG.md"; then
  report true "bundling reads the Cargo package and root changelog" ""
else
  report false "bundling reads the Cargo package and root changelog" "wrong bundle"
fi
before="$(stat -f '%i:%m:%Lp' "$release/chro-release.json")"
"$scripts/bundle-changelog.sh"
report "$([ "$before" = "$(stat -f '%i:%m:%Lp' "$release/chro-release.json")" ] && echo true || echo false)" \
  "unchanged metadata is not rewritten" "metadata changed"
chmod 640 "$release/chro-release.json"
printf '{"version":"old"}\n' > "$release/chro-release.json"
"$scripts/bundle-changelog.sh"
report "$([ "$(stat -f '%Lp' "$release/chro-release.json")" = 640 ] && echo true || echo false)" \
  "replacement preserves metadata permissions" "mode changed"
chmod 640 "$release/CHANGELOG.md"
printf '\n- Updated note\n' >> "$repo/CHANGELOG.md"
"$scripts/bundle-changelog.sh"
report "$([ "$(stat -f '%Lp' "$release/CHANGELOG.md")" = 640 ] && cmp -s "$repo/CHANGELOG.md" "$release/CHANGELOG.md" && echo true || echo false)" \
  "replacement preserves changelog permissions and copies the current notes" "changelog changed incorrectly"

archive "$fixture"
expect_pass "a matching archive passes"

archive "$fixture"
printf '## %s\n\n- Last section\n' "$version" > "$app/CHANGELOG.md"
expect_pass "the section may be the last one"

archive "$fixture"
cp "$repo/CHANGELOG.md" "$app/CHANGELOG.md"
expect_pass "the repository's CHANGELOG has the section"

archive "$fixture"
printf '{"version":"999.0.0"}\n' > "$app/chro-release.json"
expect_fail "another version fails" "999.0.0"

archive "$fixture"
printf '{}\n' > "$app/chro-release.json"
expect_fail "a release file without a version fails" "chro-release.json"

archive "$fixture"
rm "$app/chro-release.json"
expect_fail "a missing release file fails" "chro-release.json"

archive "$fixture"
printf '## 999.0.0\n\n- Other\n' > "$app/CHANGELOG.md"
expect_fail "a CHANGELOG without the section fails" "## $version"

archive "$fixture"
printf '## %s0\n\n- Longer version\n' "$version" > "$app/CHANGELOG.md"
expect_fail "a longer version is not the section" "## $version"

archive "$fixture"
printf '## %s\n\n## 0.0.1\n\n- First\n' "$version" > "$app/CHANGELOG.md"
expect_fail "an empty section fails" "## $version"

archive "$fixture"
rm "$app/CHANGELOG.md"
expect_fail "a missing CHANGELOG fails" "CHANGELOG.md"

fixture="$work/none.xcarchive"
expect_fail "a missing archive fails" "no app"

# testflight.sh: the stub's archive action copies $FIXTURE to the archive path, and every
# xcodebuild action is logged. The export action is the one that uploads.
mkdir -p "$work/bin"
cat > "$work/bin/xcodegen" <<'STUB'
#!/usr/bin/env bash
STUB
cat > "$work/bin/xcodebuild" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
action=archive
archive_path=""
while [ $# -gt 0 ]; do
  case "$1" in
    -exportArchive) action=export ;;
    -archivePath) archive_path="$2"; shift ;;
  esac
  shift
done
echo "$action" >> "$ACTIONS"
[ "$action" = export ] || cp -R "$FIXTURE" "$archive_path"
STUB
chmod +x "$work/bin/xcodegen" "$work/bin/xcodebuild"

run_testflight() {
  : > "$work/actions"
  rm -rf "$scripts/../build/testflight-$build_number"
  PATH="$work/bin:$PATH" ACTIONS="$work/actions" FIXTURE="$fixture" \
    ASC_KEY_ID=unused ASC_ISSUER_ID=unused ASC_KEY_PATH=/dev/null \
    "$scripts/testflight.sh" "$build_number" 2>&1
}

fixture="$work/Chro.xcarchive"
archive "$fixture"
if output="$(run_testflight)" && [ "$(tr '\n' ' ' < "$work/actions")" = "archive export " ]; then
  report true "testflight.sh uploads a matching archive" ""
else
  report false "testflight.sh uploads a matching archive" "$output"
fi

archive "$fixture"
printf '{"version":"999.0.0"}\n' > "$app/chro-release.json"
if output="$(run_testflight)"; then
  report false "testflight.sh stops before the upload on another version" "$output"
elif [ "$(tr '\n' ' ' < "$work/actions")" = "archive " ]; then
  report true "testflight.sh stops before the upload on another version" ""
else
  report false "testflight.sh stops before the upload on another version" "$output"
fi

archive "$fixture"
printf '## 999.0.0\n\n- Other\n' > "$app/CHANGELOG.md"
if output="$(run_testflight)"; then
  report false "testflight.sh stops before the upload without the section" "$output"
elif [ "$(tr '\n' ' ' < "$work/actions")" = "archive " ]; then
  report true "testflight.sh stops before the upload without the section" ""
else
  report false "testflight.sh stops before the upload without the section" "$output"
fi

if [ "$failures" -gt 0 ]; then
  echo "$failures failed"
  exit 1
fi
echo "all passed"
