#!/usr/bin/env bash
# Database concurrency and CI-dispatch regressions use only Python's stdlib.
set -euo pipefail
if [ -n "${PARITY_FIXTURE:-}" ]; then
  cd "$PARITY_FIXTURE"
else
  cd "$(dirname "$0")/.."
fi
python3 -m unittest discover -s apps/api/tests -v
python3 crates/parity-harness/tests/ci_gates.py -v
