#!/usr/bin/env bash
# Signs updater payloads and manifests with the release minisign key and
# proves each signature against the public key the app ships with.
#
# Usage: sign-updater.sh FILE...   (writes FILE.minisig next to each FILE)
# Env:   CHRO_UPDATER_PRIVATE_KEY           minisign secret key, plain or base64-wrapped
#        CHRO_UPDATER_PRIVATE_KEY_PASSWORD  password of that key (may be empty)
#        CHRO_UPDATER_PUBLIC_KEY            optional .pub.b64 path, defaults to the shipped key
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
public_key_b64="${CHRO_UPDATER_PUBLIC_KEY:-$repo_root/apps/desktop/packaging/updater-public-key.pub.b64}"

if [[ -z "${CHRO_UPDATER_PRIVATE_KEY:-}" ]]; then
  echo "CHRO_UPDATER_PRIVATE_KEY is not set" >&2
  exit 1
fi
if [[ $# -eq 0 ]]; then
  echo "usage: sign-updater.sh FILE..." >&2
  exit 2
fi

work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/chro-updater.XXXXXX")"
trap 'rm -rf "$work"' EXIT
key="$work/updater.key"
public_key="$work/updater.pub"

case "$CHRO_UPDATER_PRIVATE_KEY" in
  "untrusted comment:"*) printf '%s\n' "$CHRO_UPDATER_PRIVATE_KEY" > "$key" ;;
  *) printf '%s' "$CHRO_UPDATER_PRIVATE_KEY" | tr -d '[:space:]' | base64 -d > "$key" ;;
esac
base64 -d < "$public_key_b64" > "$public_key"

for file in "$@"; do
  signature="$file.minisig"
  if ! printf '%s\n' "${CHRO_UPDATER_PRIVATE_KEY_PASSWORD:-}" \
      | minisign -S -s "$key" -m "$file" -x "$signature" >/dev/null; then
    rm -f "$signature"
    echo "could not sign $file with the updater key" >&2
    exit 1
  fi
  if ! minisign -Vm "$file" -x "$signature" -p "$public_key" >/dev/null; then
    rm -f "$signature"
    echo "signature of $file does not verify against the shipped updater public key" >&2
    exit 1
  fi
done
