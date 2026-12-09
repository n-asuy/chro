import plistlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(sys.platform == 'darwin', 'requires native macOS bundle tools')
class MacBundleTests(unittest.TestCase):
    def test_architecture_check_uses_the_declared_executable(self):
        with tempfile.TemporaryDirectory() as directory:
            bundle = Path(directory) / 'Chro.app'
            binaries = bundle / 'Contents/MacOS'
            binaries.mkdir(parents=True)
            (bundle / 'Contents/Info.plist').write_bytes(
                plistlib.dumps({'CFBundleExecutable': 'host-main'})
            )
            for name in ['host-main', 'chro']:
                shutil.copy('/usr/bin/true', binaries / name)
            arch = subprocess.check_output(['lipo', '-archs', '/usr/bin/true'], text=True).strip()
            command = ['bash', str(ROOT / 'scripts/check-macos-bundle.sh'), str(bundle), arch]
            result = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            wrong_arch = subprocess.run(command[:-1] + ['invalid-architecture'], capture_output=True)
            self.assertNotEqual(wrong_arch.returncode, 0)
            (binaries / 'host-main').write_bytes(b'Invalid executable')
            corrupt = subprocess.run(command, capture_output=True)
            self.assertNotEqual(corrupt.returncode, 0)
            (binaries / 'host-main').unlink()
            missing = subprocess.run(command, capture_output=True)
            self.assertNotEqual(missing.returncode, 0)


if __name__ == '__main__':
    unittest.main()
