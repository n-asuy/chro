"""A failed native gate must survive timing/summary recording."""
from support import load_script
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

class WorkspaceDriverTests(unittest.TestCase):
    def test_failure_and_warning_policy_survive_all_phases(self):
        driver = load_script('ci-workspace')
        previous = Path.cwd()
        with tempfile.TemporaryDirectory() as directory:
            try:
                os.chdir(directory)
                summary = Path(directory) / 'summary.md'
                for phase in ('build', 'lint', 'test'):
                    with patch('sys.argv', ['ci-workspace.py', phase]), \
                         patch.dict(os.environ, {'GITHUB_STEP_SUMMARY': str(summary)}), \
                         patch.object(driver.subprocess, 'run', return_value=subprocess.CompletedProcess([], 7)) as run:
                        self.assertEqual(driver.main(), 7)
                        self.assertEqual(run.call_args.kwargs['env']['CARGO_BUILD_WARNINGS'], 'deny')
                rows = [json.loads(line) for line in Path('ci-timings.jsonl').read_text().splitlines()]
                self.assertEqual([row['exit_code'] for row in rows], [7, 7, 7])
                self.assertIn('exit 7', summary.read_text())
            finally:
                os.chdir(previous)
