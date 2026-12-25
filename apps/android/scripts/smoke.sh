#!/usr/bin/env bash
# Run via opdev on a disposable or read-only API 32 emulator whose display is
# 800x1640 at 320 dpi. Coordinates follow the synthetic workspace's layout.
set -euo pipefail
serial=${1:?pass the emulator serial}
apk=${2:?pass the path to ChroLab.apk}
[[ "$serial" =~ ^emulator-[0-9]+$ ]] || exit 2
function lab_adb() { "$ANDROID_HOME/platform-tools/adb" -s "$serial" "$@"; }
[[ $(lab_adb shell wm size | tail -1) == *' 800x1640' ]] || { echo 'Set the display to 800x1640' >&2; exit 2; }
[[ $(lab_adb shell wm density | tail -1) == *' 320' ]] || { echo 'Set the density to 320' >&2; exit 2; }
out=$(mktemp -d "${TMPDIR:-/tmp}/chro-smoke.XXXXXXXX")
echo "$out"
function capture_stage() { lab_adb exec-out screencap -p > "$out/$1.png"; }
function launch_lab() { lab_adb shell am start -W "$@" -n ai.chro.lab/.MainActivity >/dev/null; sleep 2; }
function tap() { lab_adb shell input tap "$1" "$2"; sleep "${3:-1.2}"; }
function region_hash() {
    magick "$out/$1.png" -crop "$2" +repage -depth 8 RGB:- | shasum -a 256
}
function require_change() {
    [[ $(region_hash "$1" "$3") != $(region_hash "$2" "$3") ]] || {
        echo "No change from $1 to $2" >&2; exit 1
    }
}
# The navigation bar sits above the gesture area when the device has one.
nav=$(lab_adb shell dumpsys window | sed -n 's/.*ITYPE_NAVIGATION_BAR frame=\[0,\([0-9]*\)\]\[800,1640\].*/\1/p' | head -1)
tabs_y=$(( ${nav:-1640} - 64 ))
probe=$("$(dirname "$0")/package.sh" --test | tail -1)
lab_adb install --no-incremental -r "$apk" >/dev/null
lab_adb install --no-incremental -r "$probe" >/dev/null
launch_lab -S
pid=$(lab_adb shell pidof ai.chro.lab)
sleep 6 # The posted notifications' heads-up views fold away.
capture_stage sessions
# Two questions, one ongoing update for the delegated work, three results.
posted=$(lab_adb shell dumpsys notification --noredact | grep -c 'pkg=ai.chro.lab' || true)
[[ $posted -ge 6 ]] || { echo "Expected 6 notifications, saw $posted" >&2; exit 1; }
tap 300 "$tabs_y"
capture_stage inbox
tap 400 706
capture_stage inbox-picked
require_change inbox inbox-picked 800x120+0+650
# The delegating session opens on its three questions; the first answer moves on.
tap 100 "$tabs_y"
tap 300 472 1.5
capture_stage questions
tap 300 640
capture_stage questions-next
require_change questions questions-next 800x80+0+400
lab_adb shell input keyevent BACK
sleep 1
capture_stage conversation
lab_adb shell input keyevent BACK
sleep 1
lab_adb shell input swipe 400 1300 400 500 2500
sleep 1.5
tap 300 720 1.5
tap 744 112 0.8
tap 600 128 1.5
capture_stage references
lab_adb shell input keyevent BACK
sleep 0.8
# The composer takes what the input method types, composing spans included.
tap 300 1470
lab_adb shell input keyevent BACK
sleep 1
capture_stage before
lab_adb shell input keyevent HOME
sleep 1.5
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
# Exclude the status bar: the resumed view is the one that was left.
before=$(region_hash before 800x1400+0+48)
after=$(region_hash after 800x1400+0+48)
[[ "$before" == "$after" ]] || { echo 'Resume changed the view' >&2; exit 1; }
require_change composing committed 800x240+0+1400
echo "PASS $out"
