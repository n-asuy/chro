#!/usr/bin/env bash
# Builds the phone app for devices, archives it and uploads it to TestFlight
# for the Curino LLC team.
#
#   apps/ios/scripts/testflight.sh [--no-upload] [build number]   (default: UTC timestamp)
#
# 1. scripts/release.py check: the checkout is a consistent release whose
#    CHANGELOG.md has notes for it. The executable embeds that changelog and
#    the desktop release (build.rs), so nothing older or unannounced ships.
# 2. The build host builds chro-ios for aarch64-apple-ios (build.sh ios, the
#    release profile).
# 3. bundle-app.sh packages Chro.app with this build number, signs it ad hoc
#    with bundle/device.entitlements and checks the bundle and its signature.
# 4. The app is laid out as build/testflight-<n>/Chro.xcarchive.
# 5. xcodebuild exports the archive with automatic signing, which signs it for
#    App Store distribution with the team's cloud-managed certificate, and
#    uploads it. --no-upload stops before this step and needs no key.
#
# The export authenticates with an App Store Connect API key of that team
# (Admin role, so automatic signing can use the cloud-managed distribution
# certificate and create the App Store profile), passed in the environment:
#   ASC_KEY_ID, ASC_ISSUER_ID, ASC_KEY_PATH (path to AuthKey_<id>.p8, kept outside the repo)
# The app record com.chro-ai.ios must already exist in App Store Connect.
set -euo pipefail

upload=true
if [ "${1:-}" = --no-upload ]; then
  upload=false
  shift
fi
if $upload; then
  auth=(-allowProvisioningUpdates
    -authenticationKeyPath "${ASC_KEY_PATH:?set ASC_KEY_PATH}"
    -authenticationKeyID "${ASC_KEY_ID:?set ASC_KEY_ID}"
    -authenticationKeyIssuerID "${ASC_ISSUER_ID:?set ASC_ISSUER_ID}")
fi

ios=$(cd -P "$(dirname "$0")/.." && pwd)
root=$(git -C "$ios" rev-parse --show-toplevel)
build=${MACOS_CROSS_BUILD:-$HOME/.claude/skills/macos-cross/build.sh}
build_number=${1:-$(date -u +%Y%m%d%H%M)}
out="$ios/build/testflight-$build_number"

release=$(python3 "$root/scripts/release.py" check)

executable=$(cd "$root" && "$build" ios -p ios --bin chro-ios --locked --target aarch64-apple-ios \
  --config 'profile.release.debug="line-tables-only"' --config 'profile.release.strip="none"' \
  --config 'profile.release.split-debuginfo="unpacked"' | tail -1)
[ -x "$executable" ] || { echo "the build brought back no executable" >&2; exit 1; }

mkdir -p "$ios/build"
mkdir "$out"
archive="$out/Chro.xcarchive"
app="$archive/Products/Applications/Chro.app"
mkdir -p "$(dirname "$app")"
"$ios/scripts/bundle-app.sh" --device --dsym "$archive/dSYMs/Chro.app.dSYM" --build-number "$build_number" "$executable" "$app" >/dev/null

info="$app/Info.plist"
field() { plutil -extract "$1" raw -o - "$info"; }
cat >"$archive/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>ApplicationProperties</key>
  <dict>
    <key>ApplicationPath</key><string>Applications/Chro.app</string>
    <key>Architectures</key><array><string>arm64</string></array>
    <key>CFBundleIdentifier</key><string>$(field CFBundleIdentifier)</string>
    <key>CFBundleShortVersionString</key><string>$(field CFBundleShortVersionString)</string>
    <key>CFBundleVersion</key><string>$(field CFBundleVersion)</string>
    <key>SigningIdentity</key><string>-</string>
    <key>Team</key><string>BG439TZ56H</string>
  </dict>
  <key>ArchiveVersion</key><integer>2</integer>
  <key>CreationDate</key><date>$(date -u +%Y-%m-%dT%H:%M:%SZ)</date>
  <key>Name</key><string>Chro</string>
  <key>SchemeName</key><string>Chro</string>
</dict>
</plist>
PLIST
plutil -lint -s "$archive/Info.plist"

if ! $upload; then
  echo "Archived chro $release as build $build_number (not uploaded): $archive"
  exit 0
fi

cat >"$out/ExportOptions.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>method</key><string>app-store-connect</string>
  <key>destination</key><string>upload</string>
  <key>teamID</key><string>BG439TZ56H</string>
  <key>signingStyle</key><string>automatic</string>
  <key>uploadSymbols</key><true/>
  <key>testFlightInternalTestingOnly</key><false/>
  <key>manageAppVersionAndBuildNumber</key><false/>
</dict>
</plist>
PLIST
xcodebuild -exportArchive -archivePath "$archive" \
  -exportOptionsPlist "$out/ExportOptions.plist" -exportPath "$out/export" "${auth[@]}"
echo "Uploaded chro $release as build $build_number"
