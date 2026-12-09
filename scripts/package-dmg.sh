#!/usr/bin/env bash
set -euo pipefail
app=$1
output=$2
stage=$(mktemp -d "${TMPDIR:-/tmp}/chro-dmg.XXXXXX")
trap 'rm -rf "$stage"' EXIT
# Stage the app beside its installation destination, including stapled metadata.
ditto "$app" "$stage/Chro.app"
ln -s /Applications "$stage/Applications"
hdiutil create -volname Chro -srcfolder "$stage" -ov -format UDZO "$output"
hdiutil verify "$output"
