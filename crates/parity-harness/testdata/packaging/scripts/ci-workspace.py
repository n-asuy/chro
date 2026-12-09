#!/usr/bin/env python3
"""Run the Windows workspace gate with one artifact profile and phase timings."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("build", "lint", "test"))
    phase = parser.parse_args().phase
    command = ["cargo", "clippy" if phase == "lint" else "test",
               "--locked", "--workspace", "--all-targets", "--profile", "ci"]
    if phase == "build":
        command.append("--no-run")
    if phase != "lint":
        command.append("--timings")
    # Identical compiler settings for all phases; Clippy still denies warnings.
    env = {**os.environ, "CARGO_BUILD_WARNINGS": "deny", "CARGO_INCREMENTAL": "0"}
    started = time.monotonic()
    result = subprocess.run(command, env=env, check=False)
    seconds = round(time.monotonic() - started, 3)
    row = {"phase": phase, "seconds": seconds, "exit_code": result.returncode,
           "command": command}
    with Path("ci-timings.jsonl").open("a", encoding="utf-8") as output:
        output.write(json.dumps(row) + "\n")
    print(json.dumps(row), flush=True)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(summary).open("a", encoding="utf-8") as output:
            output.write(f"\nWindows {phase}: **{seconds:.3f}s**, exit {result.returncode}.\n")
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
