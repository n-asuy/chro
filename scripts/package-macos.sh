#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
target="${CHRO_RELEASE_TARGET:-$(rustc -vV | awk '/host:/ {print $2}')}"
cd "$repo_root"

# Bake the release certificate's public team into the binary. Runtime launch
# environment cannot change shared-credential eligibility. Unsigned packaging
# deliberately clears any inherited value.
unset CHRO_RELEASE_TEAM_ID
if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  CHRO_RELEASE_TEAM_ID="$(python3 - "$APPLE_SIGNING_IDENTITY" <<'PYTEAM'
import re
import sys
match = re.fullmatch(r'Developer ID Application: .+ \(([A-Z0-9]{10})\)', sys.argv[1])
if not match:
    raise SystemExit('Use the full Developer ID Application identity, including its team ID')
print(match.group(1))
PYTEAM
)"
  export CHRO_RELEASE_TEAM_ID
fi

"$repo_root/scripts/prepare-bundle-assets.sh"
# Keep the original release code generation; remove symbols only from the
# finished bundle, before its publisher signature is applied.
export CARGO_PROFILE_RELEASE_STRIP=none
# Dictation's inference engine ships as a signed native pack, not in the app.
packs=()
if [[ "$target" == aarch64-apple-darwin ]]; then
  packs=(-p speech-engine)
fi
cargo build --locked --release --target "$target" -p app -p cli ${packs[@]+"${packs[@]}"}
cli="$repo_root/target/$target/release/chro"
bundle_resources="$repo_root/apps/desktop/bundle-resources"
mkdir -p "$bundle_resources"
rm -f \
  "$bundle_resources/chro-server" \
  "$bundle_resources/chro-server.identity.json" \
  "$bundle_resources/chro"
install -m 755 "$cli" "$bundle_resources/chro"
install -m 644 "$repo_root/LICENSE.md" "$bundle_resources/LICENSE.md"
install -m 644 "$repo_root/THIRD_PARTY_NOTICES.md" "$bundle_resources/THIRD_PARTY_NOTICES.md"
(
  cd "$repo_root/apps/desktop"
  cargo bundle --release --target "$target" -p app --format osx
)
app="$repo_root/target/$target/release/bundle/osx/Chro.app"
/usr/libexec/PlistBuddy -c 'Add :NSMicrophoneUsageDescription string Chro uses the microphone for on-device dictation.' "$app/Contents/Info.plist"
install -m 755 "$bundle_resources/chro" "$app/Contents/MacOS/chro"
# The CLI executes from Contents/MacOS. Keep no duplicate helper in Resources.
rm -f "$app/Contents/Resources/bundle-resources/chro"
cmp "$repo_root/LICENSE.md" "$app/Contents/Resources/bundle-resources/LICENSE.md"
main_executable="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")"
# Dictation's engine is a download-only release asset; a copy in the bundle
# would only move bytes around inside the installed size.
if find "$app" -iname '*speech_engine*' -o -iname '*speech-engine*' | grep -q .; then
  echo "The speech engine must not be inside $app" >&2
  exit 1
fi
/usr/bin/strip -S -x "$app/Contents/MacOS/$main_executable"
/usr/bin/strip -S -x "$app/Contents/MacOS/chro"
python3 "$repo_root/scripts/check-postlink-code.py" --before "$repo_root/target/$target/release/chro-gpui" --after "$app/Contents/MacOS/$main_executable"
python3 "$repo_root/scripts/check-postlink-code.py" --before "$cli" --after "$app/Contents/MacOS/chro"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  codesign --force --options runtime --timestamp \
    --entitlements "$repo_root/apps/desktop/packaging/entitlements.plist" \
    --sign "$APPLE_SIGNING_IDENTITY" "$app/Contents/MacOS/chro"
  # The backend is compiled into Chro and runs through a private re-exec mode,
  # so sealing the outer app also seals the complete server implementation.
  codesign --force --options runtime --timestamp \
    --entitlements "$repo_root/apps/desktop/packaging/entitlements.plist" \
    --sign "$APPLE_SIGNING_IDENTITY" "$app"
  codesign --verify --deep --strict "$app"
else
  codesign --force --timestamp=none --sign - "$app/Contents/MacOS/chro"
  codesign --force --timestamp=none --sign - "$app"
fi

mkdir -p "$repo_root/dist"
version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$repo_root/apps/desktop/Cargo.toml" | head -1)"
if [[ ${#packs[@]} -gt 0 ]]; then
  # The app admits the engine only with the app's exact signing certificate,
  # hardened runtime and library validation; the inventory is signed later.
  engine="$repo_root/dist/$(python3 "$repo_root/scripts/release.py" asset-name "$target" speech-engine)"
  install -m 644 "$repo_root/target/$target/release/libspeech_engine.dylib" "$engine"
  /usr/bin/strip -S -x "$engine"
  if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    codesign --force --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$engine"
  else
    codesign --force --timestamp=none --sign - "$engine"
  fi
  codesign --verify --strict "$engine"
  python3 "$repo_root/scripts/release.py" native-pack-manifest "$version" "$target" \
    "speech-engine:speech-engine:$engine" > "$repo_root/dist/native-packs-$target.json"
fi
tar -C "$(dirname "$app")" -czf "$repo_root/dist/Chro-$version-$target.app.tar.gz" "$(basename "$app")"
echo "$app"
