#!/usr/bin/env python3
"""Audit the frozen canonical mobile inputs without building Rust."""
import argparse
import json
import pathlib
import re
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--canonical", type=pathlib.Path, required=True)
args = parser.parse_args()
repo = pathlib.Path(__file__).resolve().parents[3]
canonical = args.canonical.resolve()
upstream = "241def612249dcbe7d0b4960bd1287cb9bb6425c"


def original(path):
    return subprocess.check_output(["git", "-C", str(repo), "show", f"{upstream}:{path}"])


def same(path, destination=None):
    target = destination or path
    assert original(path) == (canonical / target).read_bytes(), f"changed protocol input: {target}"
    print(f"unchanged: {target}")


same("crates/server-contract/src/api.rs", "crates/server-contract/src/operator/api.rs")
same("crates/server/src/mobile/testdata/rpc-schema-lock.json")
same("crates/mobile-link/testdata/e2ee-v2-vectors.json")
for name in ["preview_link_bridge.js", "preview_annotation_overlay.js"]:
    same(f"crates/server/src/routes/rpc/{name}")

allowlist = "crates/server/src/mobile/allowlist.rs"


def routes(text):
    # Parse only the production table; tests contain independent expectations.
    table = text.split("const ALLOWLIST:", 1)[1].split("];", 1)[0]
    return set(re.findall(r'allow\(\s*(GET|POST|PUT|PATCH|DELETE),\s*"([^"]+)"', table))


before = routes(original(allowlist).decode())
after = routes((canonical / allowlist).read_text())
assert before <= after, f"phone routes removed: {sorted(before - after)}"
print(f"retained: {len(before)} upstream phone routes; {len(after - before)} additions")

dispatch = (canonical / "crates/server/src/mobile/dispatch.rs").read_text()
swift = (repo / "apps/ios/ChroKit/Sources/ChroLink/ChroLink.swift").read_text()
generation = int(re.search(r"const API_GENERATION: u64 = (\d+)", dispatch)[1])
phone_generation = int(re.search(r"static let apiGeneration = (\d+)", swift)[1])
lock = json.loads((canonical / "crates/server/src/mobile/testdata/rpc-schema-lock.json").read_text())
assert generation == phone_generation == lock["api_generation"], "device generations differ"
print(f"device API generation: {generation}")

# Asset inputs are committed with the phone. Its executable sources must not
# read from the retired desktop, even through a constructed path.
for path in (repo / "apps/ios").rglob("*"):
    if not path.is_file() or any(part in {".build", ".swiftpm", "build", "DerivedData"} or part.endswith(".xcodeproj") for part in path.parts):
        continue
    if path.suffix not in {".sh", ".py", ".mjs", ".swift", ".yml"} or path == pathlib.Path(__file__).resolve():
        continue
    text = path.read_text()
    # Historical attribution comments are fine; executable path reads are not.
    code = "\n".join(line for line in text.splitlines() if not line.lstrip().startswith(("//", "#", "///")))
    assert not re.search(r"(?:apps/|\.\./)desktop/(?:package\.json|src(?:/|\b)|src-tauri|public)", code), path
    assert not re.search(r'"desktop"\s*,\s*"(?:src|src-tauri|public)"', code), path
print("no executable dependency on retired desktop inputs")
