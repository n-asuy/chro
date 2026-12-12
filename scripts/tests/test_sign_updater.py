import base64
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/sign-updater.sh'


def generate_key(directory, name, password):
    secret = directory / f'{name}.key'
    public = directory / f'{name}.pub'
    subprocess.run(
        ['minisign', '-G', '-p', str(public), '-s', str(secret)],
        input=f'{password}\n{password}\n', text=True, capture_output=True, check=True,
    )
    encoded_public = directory / f'{name}.pub.b64'
    encoded_public.write_text(base64.b64encode(public.read_bytes()).decode())
    return secret.read_text(), encoded_public


@unittest.skipUnless(shutil.which('minisign'), 'requires minisign')
class SignUpdaterTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.directory)
        self.secret, self.public = generate_key(self.directory, 'release', 'release-password')
        self.package = self.directory / 'Chro_x64-setup.exe'
        self.package.write_bytes(b'installer bytes')
        self.manifest = self.directory / 'latest-windows-x86_64.json'
        self.manifest.write_text('{"version":"1.0.0"}')

    def sign(self, secret, password, *files):
        environment = dict(
            os.environ,
            CHRO_UPDATER_PRIVATE_KEY=secret,
            CHRO_UPDATER_PRIVATE_KEY_PASSWORD=password,
            CHRO_UPDATER_PUBLIC_KEY=str(self.public),
            RUNNER_TEMP=str(self.directory),
        )
        return subprocess.run(
            ['bash', str(SCRIPT), *map(str, files)], env=environment, capture_output=True, text=True,
        )

    def assert_verifies(self, path):
        public = self.directory / 'check.pub'
        public.write_bytes(base64.b64decode(self.public.read_text()))
        subprocess.run(
            ['minisign', '-Vm', str(path), '-x', f'{path}.minisig', '-p', str(public)],
            capture_output=True, check=True,
        )

    def test_base64_wrapped_key_signs_every_file(self):
        wrapped = base64.b64encode(self.secret.encode()).decode()
        result = self.sign(wrapped, 'release-password', self.package, self.manifest)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_verifies(self.package)
        self.assert_verifies(self.manifest)

    def test_plain_minisign_key_is_accepted(self):
        result = self.sign(self.secret, 'release-password', self.package)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_verifies(self.package)

    def test_wrong_password_fails(self):
        result = self.sign(self.secret, 'not-the-password', self.package)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(Path(f'{self.package}.minisig').exists())

    def test_key_that_does_not_match_the_shipped_public_key_fails(self):
        other, _ = generate_key(self.directory, 'other', 'release-password')
        result = self.sign(other, 'release-password', self.package)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('public key', result.stderr)

    def test_missing_key_fails_before_signing(self):
        result = self.sign('', 'release-password', self.package)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('CHRO_UPDATER_PRIVATE_KEY', result.stderr)

    def test_the_key_file_does_not_outlive_the_run(self):
        result = self.sign(self.secret, 'release-password', self.package)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(self.directory.glob('chro-updater*')), [])


if __name__ == '__main__':
    unittest.main()
