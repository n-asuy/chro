#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
source_dir="$repo_root/apps/desktop/packaging/assets"
output_dir="$repo_root/apps/desktop/packaging/generated"
mkdir -p "$output_dir"

decode() {
  local name="$1"
  local expected="$2"
  openssl base64 -d -in "$source_dir/$name.b64" -out "$output_dir/$name"
  local actual
  actual="$(openssl dgst -sha256 -r "$output_dir/$name" | awk '{print $1}')"
  if [[ "$actual" != "$expected" ]]; then
    echo "bundle asset checksum mismatch for $name" >&2
    exit 1
  fi
}

decode icon.icns 374b7dcef1424c4b918af8a495fa48cfd4baba0901eab518b9d5cb6a6d6064ef
decode icon.ico 9b1a7f1eb1ca4264d70ecc63c263901bf288e706a4dd423f6bfcaf83e72a566a
decode icon.png 77006563f9d4b2dad50cce2072835f8f755d1c40e87eb0f1ac30e5cf05921342
