#!/usr/bin/env bash
# Builds the GPUI app for the iOS simulator on the build host, packages it as
# Chro.app, installs it on a simulator and launches it.
#
#   apps/ios/scripts/run-simulator.sh [--device <name>] [--screenshot <png>] [-- <cargo args>]
#
# The simulator defaults to "Chro GPUI" (an iPhone 16 Pro created on first
# use), so the SwiftUI app can stay installed on another simulator for
# side-by-side comparison. Cargo arguments default to `--profile preview`.
set -euo pipefail

device="Chro GPUI"
screenshot=
cargo_args=()
while [ $# -gt 0 ]; do
  case $1 in
    --device) device=${2:?--device needs a simulator name}; shift 2 ;;
    --screenshot) screenshot=${2:?--screenshot needs a path}; shift 2 ;;
    --) shift; cargo_args=("$@"); break ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ ${#cargo_args[@]} -gt 0 ] || cargo_args=(--profile preview)

ios_dir=$(cd -P "$(dirname "$0")/.." && pwd)
root=$(git -C "$ios_dir" rev-parse --show-toplevel)
build=${MACOS_CROSS_BUILD:-$HOME/.claude/skills/macos-cross/build.sh}

executable=$(cd "$root" && "$build" ios -p ios --bin chro-ios --locked "${cargo_args[@]}" | tail -1)
[ -x "$executable" ] || { echo "the build brought back no executable" >&2; exit 1; }

app=$(dirname "$executable")/Chro.app
rm -rf "$app"
mkdir -p "$app"
cp "$executable" "$app/chro-ios"
cp "$ios_dir/bundle/Info.plist" "$app/Info.plist"
codesign --force --sign - "$app" >/dev/null

udid=$(xcrun simctl list devices available -j |
  jq -r --arg name "$device" '[.devices[][] | select(.name == $name)][0].udid // empty')
if [ -z "$udid" ]; then
  type=$(xcrun simctl list devicetypes -j | jq -r '[.devicetypes[] | select(.name == "iPhone 16 Pro")][0].identifier')
  runtime=$(xcrun simctl list runtimes -j | jq -r '[.runtimes[] | select(.platform == "iOS" and .isAvailable)] | last | .identifier')
  udid=$(xcrun simctl create "$device" "$type" "$runtime")
fi
xcrun simctl bootstatus "$udid" -b >/dev/null
xcrun simctl install "$udid" "$app"
xcrun simctl terminate "$udid" com.chro-ai.ios 2>/dev/null || true
xcrun simctl launch "$udid" com.chro-ai.ios
if [ -n "$screenshot" ]; then
  sleep 2
  xcrun simctl io "$udid" screenshot "$screenshot" >/dev/null
  echo "$screenshot"
fi
