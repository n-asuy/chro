#!/usr/bin/env python3
"""Read the desktop Cargo package version without invoking Cargo."""
import pathlib
import re
import sys


def release_version(manifest):
    # Xcode's system Python is 3.9. Accept only an explicit package version,
    # as used by the canonical manifest; never mistake a dependency version or
    # workspace inheritance for the application's release.
    in_package = False
    versions = []
    for line in manifest.read_text().splitlines():
        if re.match(r"^\s*\[", line):
            in_package = bool(re.fullmatch(r"\s*\[package\]\s*(?:#.*)?", line))
        elif in_package and re.match(r"^\s*version\s*=", line):
            match = re.fullmatch(r'''\s*version\s*=\s*(["'])(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)\1\s*(?:#.*)?''', line)
            if not match:
                raise ValueError("package.version must be an explicit semantic version")
            versions.append(match[2])
    if len(versions) != 1:
        raise ValueError("expected exactly one explicit package.version")
    return versions[0]


if __name__ == "__main__":
    manifest = pathlib.Path(__file__).resolve().parents[3] / "apps/desktop/Cargo.toml"
    try:
        print(release_version(manifest))
    except (OSError, ValueError) as error:
        sys.exit(f"Cannot read {manifest}: {error}")
