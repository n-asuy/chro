#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

pattern="Zed('s| uses)|Cursor('s|\\.app| Agents)|vibe-codex-executor|GitButler|Conductor"
test -f Cargo.toml
test -f apps/desktop/Cargo.toml

# git grep needs nothing beyond git, which every runner has. --untracked also
# reads files not yet added (the OSS export is checked before its commit);
# ignored files stay out, as they would for any search of the tree.
status=0
git grep -n --ignore-case --extended-regexp --untracked "$pattern" -- \
    Cargo.toml crates apps/desktop README.md \
    ':(exclude,glob)**/assets/**' \
    ':(exclude,glob)**/Cargo.lock' || status=$?
if [[ $status -eq 0 ]]; then
    echo "non-documentation source contains a forbidden upstream attribution" >&2
    exit 1
elif [[ $status -ne 1 ]]; then
    exit "$status"
fi


echo "Source names verified"
