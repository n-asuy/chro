#!/usr/bin/env python3
"""Check that the parity digest exception still detects credential-like values."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


CONFIG = Path(__file__).resolve().parents[1] / '.gitleaks.toml'


def main():
    digest = hashlib.sha256(b'public gitleaks regression fixture').hexdigest()
    cases = [
        ('docs/parity/captures/fixture/commits.json', digest[:40], False),
        ('docs/parity/captures/fixture/reference.json', digest, False),
        ('docs/parity/captures/fixture/nonhex.json', 'G' + digest[1:], True),
        ('docs/parity/captures/fixture/short.json', digest[:39], True),
        ('docs/parity/captures/fixture/long.json', digest + 'a', True),
        ('docs/parity/captures/fixture/uppercase.json', digest.upper(), True),
        ('docs/parity/captures/fixture/evidence.txt', digest, True),
        ('docs/elsewhere/reference.json', digest, True),
        ('nested/docs/parity/captures/fixture/reference.json', digest, True),
    ]
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        source = root / 'source'
        for name, value, _ in cases:
            path = source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps({'api_key': value}) + '\n')
        report = root / 'report.json'
        result = subprocess.run([
            'gitleaks', 'dir', '.', '--config', str(CONFIG),
            '--redact', '--no-banner', '--report-format', 'json',
            '--report-path', str(report),
        ], cwd=source, capture_output=True, text=True)
        assert result.returncode == 1, result.stderr
        findings = json.loads(report.read_text())
        actual = {Path(row['File']).as_posix()
                  for row in findings if row['RuleID'] == 'generic-api-key'}
        expected = {name for name, _, detected in cases if detected}
        assert actual == expected, (actual, expected)
    print('PASS: exact 40/64 lowercase hex evidence allowed; non-hex keys and scope boundaries detected')


if __name__ == '__main__':
    main()
