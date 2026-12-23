#!/usr/bin/env bash
# Run via opdev on a disposable ChroLab AVD only. Coordinates assume 800x1640.
set -euo pipefail
serial=${1:?pass the ChroLab emulator serial}
apk=${2:?pass the path to ChroLab.apk}
[[ "$serial" =~ ^emulator-[0-9]+$ ]] || exit 2
function lab_adb() { "$ANDROID_HOME/platform-tools/adb" -s "$serial" "$@"; }
[[ $(lab_adb emu avd name | head -1 | tr -d '\r') == ChroLab ]] || {
    echo 'Only the isolated ChroLab AVD is supported' >&2; exit 2
}
[[ $(lab_adb shell wm size) == 'Physical size: 800x1640' ]] || exit 2
[[ $(lab_adb shell wm density) == 'Physical density: 320' ]] || exit 2
out=$(mktemp -d "${TMPDIR:-/tmp}/chro-smoke.XXXXXXXX")
echo "$out"
function capture_stage() { lab_adb exec-out screencap -p > "$out/$1.png"; }
function launch_lab() { lab_adb shell am start -W "$@" -n ai.chro.lab/.MainActivity; sleep 1.5; }
probe=$("$(dirname "$0")/package.sh" --test | tail -1)
lab_adb install --no-incremental -r "$apk"
lab_adb install --no-incremental -r "$probe"
launch_lab -S
pid=$(lab_adb shell pidof ai.chro.lab)
capture_stage start
lab_adb shell input swipe 400 655 400 205 400
sleep 2
capture_stage scroll
lab_adb shell input tap 710 108
sleep 0.5
lab_adb shell input tap 342 1548
sleep 0.8
lab_adb shell input text chro
sleep 0.5
capture_stage keyboard
lab_adb shell input keyevent BACK
sleep 1
capture_stage before
lab_adb shell input keyevent HOME
sleep 1
launch_lab
[[ $(lab_adb shell pidof ai.chro.lab) == "$pid" ]] || exit 1
capture_stage after
lab_adb shell am instrument -w ai.chro.lab.test/.InputProbe | tee "$out/status" |
while IFS= read -r line; do
    case "$line" in
        *stage=composing*) capture_stage composing ;;
        *stage=committed*) capture_stage committed ;;
    esac
done
grep -q '^INSTRUMENTATION_CODE: -1' "$out/status"
# Exclude system bars, keyboard and blinking caret. The app must visibly
# scroll, restore the same GPUI area and update the draft between IME steps.
function region_hash() {
    magick "$out/$1.png" -crop "$2" +repage -depth 8 RGB:- | shasum -a 256
}
function require_change() {
    local first second
    first=$(region_hash "$1" "$3")
    second=$(region_hash "$2" "$3")
    [[ "$first" != "$second" ]] || { echo "No change from $1 to $2" >&2; exit 1; }
}
require_change start scroll 800x360+0+180
require_change scroll before 800x108+0+55
require_change keyboard before 800x500+0+1040
before=$(region_hash before 800x1440+0+52)
after=$(region_hash after 800x1440+0+52)
[[ "$before" == "$after" ]] || { echo 'Resume changed the GPUI view' >&2; exit 1; }
require_change composing committed 800x136+0+1350
echo "PASS $out"
