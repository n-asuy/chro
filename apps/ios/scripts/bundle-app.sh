#!/usr/bin/env bash
# Packages a built chro-ios executable as Chro.app, signs it ad hoc and checks
# the result. run-simulator.sh, testflight.sh and the iOS Check workflow all
# bundle through this script, so the app they install, upload and check is the
# same.
#
#   apps/ios/scripts/bundle-app.sh [--device] [--dsym <path>] [--build-number <n>] <executable> <Chro.app>
#
# The bundle holds the executable, bundle/Info.plist with the toolchain keys
# Xcode records (App Store Connect rejects a build without them), the app icon
# compiled from bundle/AppIcon.xcassets, the privacy manifest and the licence
# texts of the embedded assets and dependencies.
#
# Without --device the app is for the simulator, whose entitlements build.rs
# links into the executable. A --device app carries bundle/device.entitlements
# in its signature; the TestFlight export re-signs it for distribution.
set -euo pipefail

platform=iphonesimulator
build_number=
symbols=
while [ $# -gt 0 ]; do
  case $1 in
    --dsym) symbols=${2:?--dsym needs a path}; shift 2 ;;
    --device) platform=iphoneos; shift ;;
    --build-number) build_number=${2:?--build-number needs a value}; shift 2 ;;
    --) shift; break ;;
    -*) echo "unknown option: $1" >&2; exit 2 ;;
    *) break ;;
  esac
done
[ $# -eq 2 ] || { echo "usage: bundle-app.sh [--device] [--dsym <path>] [--build-number <n>] <executable> <Chro.app>" >&2; exit 2; }
executable=$1
app=$2

fail() {
  echo "bundle-app.sh: $1" >&2
  exit 1
}

ios=$(cd -P "$(dirname "$0")/.." && pwd)
bundle="$ios/bundle"
[ -x "$executable" ] || fail "$executable is not an executable"

rm -rf "$app"
mkdir -p "$app"
plist="$app/Info.plist"
cp "$bundle/Info.plist" "$plist"
binary="$app/$(plutil -extract CFBundleExecutable raw -o - "$plist")"
cp "$executable" "$binary"
[ -z "$build_number" ] || plutil -replace CFBundleVersion -string "$build_number" "$plist"
minimum=$(plutil -extract MinimumOSVersion raw -o - "$plist")

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ -n "$symbols" ]; then
  bash "$ios/scripts/archive-symbols.sh" "$binary" "$symbols" "$work"
  strip -S -x "$binary"
fi

# The app icon: Assets.car, the home screen PNGs and CFBundleIcons.
xcrun actool "$bundle/AppIcon.xcassets" --compile "$app" \
  --platform "$platform" --target-device iphone --minimum-deployment-target "$minimum" \
  --app-icon AppIcon --output-partial-info-plist "$work/icon.plist" \
  --errors --warnings --output-format human-readable-text >"$work/actool.log" ||
  { cat "$work/actool.log" >&2; fail "actool could not compile the app icon"; }
/usr/libexec/PlistBuddy -c "Merge $work/icon.plist" "$plist" >/dev/null

# The toolchain the executable was linked against: the build host links with
# this Mac's SDK and records its version (build.sh ios), so these keys describe
# the binary as Xcode would.
sdk_version=$(xcrun --sdk "$platform" --show-sdk-version)
sdk_build=$(xcrun --sdk "$platform" --show-sdk-build-version)
xcode=$(xcodebuild -version)
xcode_build=$(sed -n 's/^Build version //p' <<<"$xcode")
IFS=. read -r xcode_major xcode_minor xcode_patch <<<"$(sed -n 's/^Xcode //p' <<<"$xcode")"
case $platform in
  iphoneos) supported=iPhoneOS ;;
  iphonesimulator) supported=iPhoneSimulator ;;
esac
plutil -replace CFBundleSupportedPlatforms -json "[\"$supported\"]" "$plist"
for pair in \
  "BuildMachineOSBuild=$(sw_vers -buildVersion)" \
  "DTCompiler=com.apple.compilers.llvm.clang.1_0" \
  "DTPlatformBuild=$sdk_build" \
  "DTPlatformName=$platform" \
  "DTPlatformVersion=$sdk_version" \
  "DTSDKBuild=$sdk_build" \
  "DTSDKName=$platform$sdk_version" \
  "DTXcode=$(printf '%d%d%d' "$xcode_major" "${xcode_minor:-0}" "${xcode_patch:-0}")" \
  "DTXcodeBuild=$xcode_build"; do
  plutil -replace "${pair%%=*}" -string "${pair#*=}" "$plist"
done

cp "$bundle/PrivacyInfo.xcprivacy" "$app/PrivacyInfo.xcprivacy"
notices=("$ios/assets/diagram/mermaid-licenses.txt" "$bundle/asset-notices.txt"
  "$bundle/dependency-notices.txt" "$bundle/runtime-notices.txt")
cp "${notices[@]}" "$app/"

if [ "$platform" = iphoneos ]; then
  codesign --force --sign - --entitlements "$bundle/device.entitlements" --generate-entitlement-der "$app" 2>/dev/null
else
  codesign --force --sign - "$app" 2>/dev/null
fi

# The checks: what an install or an upload would otherwise reject later.
plutil -lint -s "$plist" || fail "Info.plist is malformed"
python3 "$ios/scripts/check-disclosures.py" "$app"
for notice in "${notices[@]}"; do
  [ -s "$notice" ] && cmp -s "$notice" "$app/${notice##*/}" || fail "missing or altered notice: $notice"
done
codesign --verify --strict --deep "$app" || fail "the signature does not verify"
[ "$(lipo -archs "$binary")" = arm64 ] || fail "the executable is not arm64 only"
if [ -n "$symbols" ]; then
  uuid() { dwarfdump --uuid "$1" | awk '$1 == "UUID:" && $3 == "(arm64)" {print $2}'; }
  actual=$(uuid "$binary")
  [ -n "$actual" ] && [ "$actual" = "$(uuid "$symbols")" ] || fail "device debug UUID mismatch"
fi
# App Store Connect rejects an arm64 binary whose bundle does not require
# arm64 (ITMS-90502); Xcode adds this key to its own builds.
plutil -extract UIRequiredDeviceCapabilities json -o - "$plist" | grep -q '"arm64"' ||
  fail "Info.plist does not require arm64 (UIRequiredDeviceCapabilities)"
build_version=$(xcrun vtool -show-build "$binary" | awk '$1 == "platform" { p = $2 } $1 == "minos" { m = $2 } $1 == "sdk" { s = $2 } END { print p, m, s }')
case $platform in
  iphoneos) expected="IOS $minimum $sdk_version" ;;
  iphonesimulator) expected="IOSSIMULATOR $minimum $sdk_version" ;;
esac
[ "$build_version" = "$expected" ] ||
  fail "the executable is built for \"$build_version\", the bundle declares \"$expected\" (platform, minimum OS, SDK)"
[ -f "$app/Assets.car" ] || fail "no compiled asset catalog"
[ "$(plutil -extract CFBundleIcons.CFBundlePrimaryIcon.CFBundleIconName raw -o - "$plist")" = AppIcon ] ||
  fail "Info.plist names no app icon"
if [ "$platform" = iphoneos ]; then
  identifier=$(plutil -extract CFBundleIdentifier raw -o - "$plist")
  codesign -d --entitlements "$work/entitlements.plist" --xml "$app" 2>/dev/null
  granted=$(plutil -extract application-identifier raw -o - "$work/entitlements.plist")
  [ "${granted#*.}" = "$identifier" ] || fail "the signature grants $granted, not the bundle identifier $identifier"
fi
echo "$app"
