from support import load_script as module
import json
import plistlib
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

def fixture_consumers(root, version='0.1.47'):
    for relative in ('apps/cli/npx-cli/package.json', 'scripts/release-metadata.json'):
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({'version': version}))
    path = root / 'apps/desktop/assets/CHANGELOG.md'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text((root / 'CHANGELOG.md').read_text())


class ReleaseTests(unittest.TestCase):
    def test_reserved_versions_are_rejected_before_preparation_or_tagging(self):
        release = module('release')
        from unittest.mock import patch
        for version in ['0.1.58', '0.1.63', '0.1.64']:
            with self.subTest(version=version), patch.object(release, 'versions', return_value={name: version for name in release.PACKAGES}):
                for tag in (None, 'v' + version):
                    with self.assertRaisesRegex(ValueError, 'newer.*0.1.64'):
                        release.check(ROOT, tag)
                with self.assertRaisesRegex(ValueError, 'newer.*0.1.64'):
                    release.prepare(ROOT, version)

    def test_stable_asset_contract(self):
        release = module('release')
        import subprocess, sys
        for target, kind, expected in [
            ('aarch64-apple-darwin', 'dmg', 'Chro_aarch64.dmg'),
            ('x86_64-apple-darwin', 'dmg', 'Chro_x64.dmg'),
            ('x86_64-pc-windows-msvc', 'installer', 'Chro_x64-setup.exe'),
            ('aarch64-apple-darwin', 'updater', 'Chro_aarch64.app.tar.gz'),
            ('x86_64-apple-darwin', 'updater', 'Chro_x64.app.tar.gz'),
        ]:
            with self.subTest(target=target, kind=kind):
                self.assertEqual(release.asset_name(target, kind), expected)
                emitted = subprocess.check_output([sys.executable, str(ROOT / 'scripts/release.py'), 'asset-name', target, kind], text=True)
                self.assertEqual(emitted.strip(), expected)



    def test_native_pack_manifest_matches_the_signed_inventory_schema(self):
        import hashlib
        release = module('release')
        self.assertEqual(release.asset_name('aarch64-apple-darwin', 'speech-engine'),
                         'speech-engine-aarch64-apple-darwin.dylib')
        with self.assertRaises(ValueError):
            release.asset_name('x86_64-apple-darwin', 'speech-engine')
        with tempfile.TemporaryDirectory() as directory:
            engine = Path(directory) / 'speech-engine-aarch64-apple-darwin.dylib'
            engine.write_bytes(b'engine')
            manifest = release.native_pack_manifest('0.1.65', 'aarch64-apple-darwin',
                                                    [('speech-engine', 'speech-engine', engine)])
        # The application rejects unknown fields, so the exact key sets matter.
        self.assertEqual(set(manifest), {'schema', 'version', 'target', 'abi', 'artifacts'})
        self.assertEqual((manifest['schema'], manifest['abi']), (1, 1))
        self.assertEqual(manifest['artifacts'], [{
            'id': 'speech-engine', 'kind': 'speech-engine',
            'file': 'speech-engine-aarch64-apple-darwin.dylib', 'bytes': 6,
            'sha256': hashlib.sha256(b'engine').hexdigest()}])
        for kind in ['unknown', 'syntax', 'speech-model']:
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                release.native_pack_manifest('0.1.65', 'aarch64-apple-darwin', [('speech-engine', kind, engine)])

    def test_staged_pack_cache_is_private_and_laid_out_like_the_application_cache(self):
        release = module('release')
        import hashlib, stat
        with tempfile.TemporaryDirectory() as directory:
            dist = Path(directory) / 'dist'
            dist.mkdir()
            engine = dist / 'speech-engine-aarch64-apple-darwin.dylib'
            engine.write_bytes(b'engine')
            manifest = dist / 'native-packs-aarch64-apple-darwin.json'
            manifest.write_text(json.dumps(release.native_pack_manifest(
                '0.1.65', 'aarch64-apple-darwin', [('speech-engine', 'speech-engine', engine)])))
            (dist / 'native-packs-aarch64-apple-darwin.json.minisig').write_text('signature')
            cache = Path(directory) / 'cache'
            release.stage_native_packs(manifest, cache)
            root = cache / '0.1.65' / 'aarch64-apple-darwin'
            digest = hashlib.sha256(b'engine').hexdigest()
            self.assertEqual((root / 'manifest.json').read_bytes(), manifest.read_bytes())
            self.assertEqual((root / 'manifest.minisig').read_text(), 'signature')
            engine_root = cache / 'engines' / 'abi-1' / digest
            staged = engine_root / 'engine'
            self.assertEqual(staged.read_bytes(), b'engine')
            for path in [cache, cache / '0.1.65', root,
                         cache / 'engines', cache / 'engines' / 'abi-1', engine_root]:
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o700, path)
            for path in [root / 'manifest.json', root / 'manifest.minisig', staged]:
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600, path)
                self.assertEqual(path.stat().st_nlink, 1, path)

    def test_a_pack_load_passes_only_when_the_admitted_engine_answered(self):
        release = module('release')
        release.check_native_pack_load('{"failed":"the model could not be opened: no such file"}')
        for answer in ['{"failed":"the speech engine could not be admitted: Native pack signing certificate differs"}',
                       '{"failed":"the speech engine is not installed: Pack cache"}',
                       '"ready"', 'not json', '']:
            with self.subTest(answer=answer), self.assertRaises(ValueError):
                release.check_native_pack_load(answer)

    def test_curated_changelog_section_and_stable_version(self):
        release = module('release')
        self.assertEqual(release.release_notes('# Changelog\n\n## 0.1.65\n\n- New.\n\n## 0.1.57\nOld', '0.1.65'), '- New.')
        with self.assertRaises(ValueError):
            release.release_notes('## 0.1.57\nOld', '0.1.65')
        for version in ['0.1.65-rc.1', 'v0.1.65', '0.1', '01.1.58']:
            with self.assertRaises(ValueError):
                release.stable_version(version)

    def test_legacy_feed_contains_both_mac_platforms(self):
        release = module('release')
        manifests = {
            'darwin-aarch64': {'version': '0.1.65', 'notes': 'Curated', 'url': 'https://example/a', 'signature': 'a'},
            'darwin-x86_64': {'version': '0.1.65', 'notes': 'Curated', 'url': 'https://example/b', 'signature': 'b'},
            'windows-x86_64': {'version': '0.1.65', 'notes': 'Curated', 'url': 'https://example/c', 'signature': 'c'},
        }
        feed = release.compatibility_feeds(manifests)
        self.assertEqual(set(feed['darwin']['platforms']), {'darwin-aarch64', 'darwin-x86_64'})
        self.assertEqual(feed['darwin']['platforms']['darwin-aarch64']['signature'], 'a')
        self.assertEqual(set(feed['windows']['platforms']), {'windows-x86_64'})
        for manifest in manifests.values():
            manifest.update(disabled=True, allowDowngrade=True)
        recovery = release.compatibility_feeds(manifests)
        self.assertTrue(recovery['darwin']['disabled'])
        self.assertTrue(recovery['windows']['allowDowngrade'])

    def test_preparation_updates_all_versions_without_losing_file_permissions(self):
        release = module('release')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for package in ['app', 'server', 'cli']:
                path = root / release.PACKAGES[package]
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('[package]\nversion = "0.1.47"\n')
                path.chmod(0o640)
            (root / 'apps/desktop/Info.plist').write_bytes(plistlib.dumps({
                'CFBundleVersion': '0.1.47', 'CFBundleShortVersionString': '0.1.47'}))
            notes = root / 'CHANGELOG.md'
            notes.parent.mkdir(exist_ok=True)
            notes.write_text('## 0.1.65\n- Release.\n')
            (root / 'Cargo.lock').write_text(''.join(f'[[package]]\nname = "{name}"\nversion = "0.1.47"\n\n' for name in ['app', 'chro-server', 'cli']))
            fixture_consumers(root)
            release.prepare(root, '0.1.65')
            self.assertEqual(set(release.versions(root).values()), {'0.1.65'})
            self.assertEqual((root / 'apps/desktop/Cargo.toml').stat().st_mode & 0o777, 0o640)
            for relative in (release.NPM_PACKAGE, release.RELEASE_METADATA):
                self.assertEqual(json.loads((root / relative).read_text())['version'], '0.1.65')
            for relative in (release.NPM_PACKAGE, release.RELEASE_METADATA):
                path = root / relative
                original = path.read_text()
                path.write_text(json.dumps({'version': '0.1.64'}))
                with self.assertRaisesRegex(ValueError, 'version differs'):
                    release.check(root)
                path.write_text(original)
            with self.assertRaisesRegex(ValueError, 'tag differs'):
                release.check(root, 'v0.1.64')
            bundled = root / release.DESKTOP_CHANGELOG
            original = bundled.read_text()
            bundled.write_text('Uncurated notes')
            with self.assertRaisesRegex(ValueError, 'bundled desktop changelog differs'):
                release.check(root)
            bundled.write_text(original)
            bundle = plistlib.loads((root / release.BUNDLE_PLIST).read_bytes())
            self.assertEqual(bundle['CFBundleVersion'], '0.1.65')
            self.assertEqual(bundle['CFBundleShortVersionString'], '0.1.65')
            bundle['CFBundleVersion'] = '0.1.64'
            (root / release.BUNDLE_PLIST).write_bytes(plistlib.dumps(bundle))
            with self.assertRaisesRegex(ValueError, 'bundle version differs'):
                release.check(root)
            with self.assertRaises(ValueError):
                release.atomic_replace(notes, 'stale content', 'replacement')
            self.assertIn('Release.', notes.read_text())

    def test_invalid_lockfile_is_rejected_before_modifying_manifests(self):
        release = module('release')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for package in ['app', 'server', 'cli']:
                path = root / release.PACKAGES[package]
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('[package]\nversion = "0.1.47"\n')
            (root / 'apps/desktop/Info.plist').write_bytes(plistlib.dumps({
                'CFBundleVersion': '0.1.47', 'CFBundleShortVersionString': '0.1.47'}))
            notes = root / 'CHANGELOG.md'
            notes.parent.mkdir(exist_ok=True)
            notes.write_text('## 0.1.65\n- Release.\n')
            fixture_consumers(root)
            (root / 'Cargo.lock').write_text('')
            with self.assertRaises(ValueError):
                release.prepare(root, '0.1.65')
            self.assertEqual(set(release.versions(root).values()), {'0.1.47'})

    def test_release_and_tag_commands_create_only_local_reviewed_tags(self):
        import contextlib
        import io
        import subprocess
        from unittest.mock import patch
        release = module('release')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(['git', 'init', '-q', str(root)], check=True)
            for package in ['app', 'server', 'cli']:
                path = root / release.PACKAGES[package]
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('[package]\nversion = "0.1.65"\n')
            (root / 'apps/desktop/Info.plist').write_bytes(plistlib.dumps({
                'CFBundleVersion': '0.1.65', 'CFBundleShortVersionString': '0.1.65'}))
            notes = root / 'CHANGELOG.md'
            notes.parent.mkdir(exist_ok=True)
            notes.write_text('## 0.1.65\n- Release.\n')
            (root / 'Cargo.lock').write_text(''.join(f'[[package]]\nname = \"{name}\"\nversion = \"0.1.65\"\n\n' for name in ['app', 'chro-server', 'cli']))
            fixture_consumers(root, '0.1.65')
            subprocess.run(['git', 'add', '.'], cwd=root, check=True)
            subprocess.run(['git', '-c', 'user.name=Release test', '-c', 'user.email=release@example.invalid', 'commit', '-qm', 'Release fixture'], cwd=root, check=True)
            release.ROOT = root
            with patch('sys.argv', ['release.py', 'tag']), contextlib.redirect_stdout(io.StringIO()), patch.dict('os.environ', {'GIT_COMMITTER_NAME': 'Release test', 'GIT_COMMITTER_EMAIL': 'release@example.invalid'}):
                release.main()
            self.assertEqual(subprocess.check_output(['git', 'tag'], cwd=root, text=True).strip(), 'v0.1.65')
            self.assertEqual(subprocess.check_output(['git', 'remote'], cwd=root, text=True), '')
            (root / 'crates/server/Cargo.toml').write_text('[package]\nversion = "0.1.57"\n')
            with self.assertRaisesRegex(ValueError, 'versions differ'):
                release.check(root)
            (root / 'crates/server/Cargo.toml').write_text('[package]\nversion = "0.1.65"\n')
            notes.write_text('## 0.1.66\n- Next release.\n\n## 0.1.65\n- Release.\n')
            fixture_consumers(root, '0.1.65')
            subprocess.run(['git', 'add', '.'], cwd=root, check=True)
            subprocess.run(['git', '-c', 'user.name=Release test', '-c', 'user.email=release@example.invalid', 'commit', '-qm', 'Curated next notes'], cwd=root, check=True)
            identity = {'GIT_AUTHOR_NAME': 'Release test', 'GIT_AUTHOR_EMAIL': 'release@example.invalid',
                        'GIT_COMMITTER_NAME': 'Release test', 'GIT_COMMITTER_EMAIL': 'release@example.invalid'}
            with patch('sys.argv', ['release.py', 'release', '0.1.66']), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()), patch.dict('os.environ', identity):
                release.main()
            self.assertEqual(set(release.versions(root).values()), {'0.1.66'})
            self.assertEqual(subprocess.check_output(['git', 'tag'], cwd=root, text=True).split(), ['v0.1.65', 'v0.1.66'])
            self.assertEqual(subprocess.check_output(['git', 'status', '--porcelain'], cwd=root, text=True), '')
            self.assertEqual(subprocess.check_output(['git', 'remote'], cwd=root, text=True), '')


if __name__ == '__main__':
    unittest.main()
