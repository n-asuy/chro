#!/usr/bin/env bash
# Package an already built ARM64 library for an isolated emulator.
set -euo pipefail
source_dir=$(cd "$(dirname "$0")/.." && pwd)
sdk=${ANDROID_HOME:?set ANDROID_HOME}
tools="$sdk/build-tools/35.0.0"
jar="$sdk/platforms/android-36/android.jar"
out=$(mktemp -d "${TMPDIR:-/tmp}/chro-apk.XXXXXXXX")
mkdir -p "$out/lib/arm64-v8a" "$out/classes"
if [[ "${1:-}" == --test ]]; then
    source_dir="$source_dir/tests"
    name=InputProbe
else
    cp "${1:?path to libchro_android.so}" "$out/lib/arm64-v8a/libchro_android.so"
    name=MainActivity
fi
cd "$out"
javac -encoding UTF-8 --release 17 -classpath "$jar" -d classes "$source_dir/$name.java"
"$tools/d8" --lib "$jar" --min-api 26 --output . $(find classes -name '*.class')
"$tools/aapt2" link -I "$jar" --manifest "$source_dir/AndroidManifest.xml" -o base.apk
zip -qr base.apk classes.dex lib
"$tools/zipalign" -p 4 base.apk aligned.apk
# Use only the existing standard Android debug certificate. Never create a key.
"$tools/apksigner" sign --ks "$HOME/.android/debug.keystore" --ks-key-alias androiddebugkey \
    --ks-pass pass:android --key-pass pass:android --out ChroLab.apk aligned.apk
"$tools/apksigner" verify ChroLab.apk
echo "$out/ChroLab.apk"
