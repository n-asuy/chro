#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
source_dir="$repo_root/apps/desktop/packaging/assets"
output_dir="$repo_root/apps/desktop/packaging/generated"
mkdir -p "$output_dir"

for name in icon.icns icon.ico icon.png; do
  openssl base64 -d -in "$source_dir/$name.b64" -out "$output_dir/$name"
  test -s "$output_dir/$name"
done
