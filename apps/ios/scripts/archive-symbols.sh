#!/usr/bin/env bash
# The build driver returns only the executable. Resolve its debug map against
# the same checkout and toolchain mounts, fetching only referenced objects.
set -euo pipefail
binary=$1
symbols=$2
work=$3
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
common=$(git -C "$root" rev-parse --path-format=absolute --git-common-dir)
repo=$(basename "$(dirname "$common")")
tree=src/$repo.checkouts/$(basename "$root")-$(printf %s "$root" | shasum | cut -c1-8)
host=${MACOS_CROSS_HOST:-spark}

nm -ap "$binary" | awk '$5 == "OSO" {sub(/\(.*/, "", $6); print $6}' | sort -u > "$work/objects"
grep -q '^/src/target/' "$work/objects" || { echo "Missing device debug map" >&2; exit 1; }
while read -r object; do
  case "$object" in
    *..*) exit 1 ;;
    /src/target/aarch64-apple-ios/release/*.o|/src/target/aarch64-apple-ios/release/*.rlib) ;;
    /cache/rustup/toolchains/*/lib/rustlib/aarch64-apple-ios/lib/*.rlib) ;;
    *) echo "Unexpected debug object: $object" >&2; exit 1 ;;
  esac
done < "$work/objects"

fetch_objects() {
  sed -n "s|^/$1/||p" "$work/objects" > "$work/list"
  [ -s "$work/list" ] || return 0
  mkdir -p "$work/$1"
  rsync -a -e 'ssh -o ClearAllForwardings=yes' --files-from="$work/list" \
    "$host:.cache/macos-cross/$2/" "$work/$1/"
}
fetch_objects src "$tree"
fetch_objects cache cache
mkdir -p "$(dirname "$symbols")"
dsymutil --oso-prepend-path "$work" "$binary" -o "$symbols"
# A UUID alone also matches an empty debug companion.
dwarfdump --debug-line "$symbols" | awk '/^0x[0-9a-f]+ +[1-9]/ {found=1} END {exit !found}' ||
  { echo "No source lines in $symbols" >&2; exit 1; }
