"""Exercise cross-target CI dispatch without invoking a compiler."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


class CrossTargetGateTests(unittest.TestCase):
    def test_ios_lints_the_phone_app_for_the_device_target(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            calls = directory / 'calls'
            for binary in ('cargo', 'cargo-zigbuild'):
                program = directory / binary
                program.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$CI_TEST_CALLS"\n')
                program.chmod(0o755)
            result = subprocess.run(['bash', str(ROOT / 'scripts/ci-rust-workspace.sh'), 'aarch64-apple-ios'], env={**os.environ, 'PATH': str(directory) + os.pathsep + os.environ['PATH'], 'CI_TEST_CALLS': str(calls)}, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(any('clippy' in row and '-p ios' in row and '--target aarch64-apple-ios' in row and '--locked' in row and '-D warnings' in row for row in calls.read_text().splitlines()))

    def test_regular_pull_request_checks_the_web_host(self):
        workflow = (ROOT / '.github/workflows/check.yml').read_text()
        self.assertIn('uses: ./.github/workflows/web-bundle.yml', workflow)
        web_gate = (ROOT / '.github/workflows/web-bundle.yml').read_text()
        self.assertIn('working-directory: apps/web', web_gate)
        self.assertIn('--target wasm32-unknown-unknown -p host-web', web_gate)


if __name__ == '__main__':
    unittest.main()
