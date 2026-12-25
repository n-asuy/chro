#!/bin/bash
# From the repo root, pass a dedicated booted, paired simulator and fixture session.
set -euo pipefail
udid=${1:?simulator UDID}
focus=${2:?fixture session id}
out=${3:?new absolute output directory}
[[ $out == /* && $udid =~ ^[[:xdigit:]-]{36}$ ]] || exit 2
mkdir -m 700 "$out"
src=$(cd "$(dirname "$0")" && pwd)
xcrun simctl get_app_container "$udid" com.chro-ai.ios app >/dev/null
xcrun -sdk iphonesimulator clang -dynamiclib -target arm64-apple-ios18.0-simulator \
    -framework UIKit -framework Foundation -framework QuartzCore \
    -o "$out/frame.dylib" "$src/frame.m"
cp -R .claude/ios-ui-driver "$out/ui"
cd "$out/ui"
# Keep simctl's injected probe alive. The unmodified driver relaunches the app.
sed -i '' 's/app.launch()/app.activate()/' UITests/Driver.swift
xcodegen generate
args=(-project Driver.xcodeproj -scheme Driver -destination "id=$udid" -derivedDataPath "$out/build")
xcodebuild build-for-testing "${args[@]}" >"$out/build.log" 2>&1
for screen in session list; do
    base=$out/$screen
    xcrun simctl terminate "$udid" com.chro-ai.ios 2>/dev/null || true
    SIMCTL_CHILD_FRAME_LOG="$base.log" SIMCTL_CHILD_DYLD_INSERT_LIBRARIES="$out/frame.dylib" \
        xcrun simctl launch "$udid" com.chro-ai.ios -ChroScreen "$screen" -ChroFocus "$focus"
    sleep 4
    xcrun simctl io "$udid" screenshot "$base.png"
    drag=drag:0.52,0.26,0.52,0.76
    if [[ $screen == list ]]; then drag=drag:0.52,0.76,0.52,0.26; fi
    TEST_RUNNER_CHRO_STEPS="wait:2;shot:$base-start.png;$drag;$drag;$drag;$drag;$drag;$drag;wait:3;shot:$base-end.png" \
        xcodebuild test-without-building "${args[@]}" -parallel-testing-enabled NO >"$base.x" 2>&1
    sleep 42
    xcrun simctl io "$udid" screenshot "$base-idle.png"
    python3 "$src/report.py" "$base.log"
done
