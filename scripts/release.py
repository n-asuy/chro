#!/usr/bin/env python3
"""Prepare and validate local release inputs. Publication is a separate step."""
import argparse
import hashlib
import json
import os
import plistlib
import tempfile
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = {'app': 'apps/desktop/Cargo.toml', 'server': 'crates/server/Cargo.toml', 'cli': 'crates/cli/Cargo.toml'}
NPM_PACKAGE = 'apps/cli/npx-cli/package.json'
RELEASE_METADATA = 'scripts/release-metadata.json'
DESKTOP_CHANGELOG = 'apps/desktop/assets/CHANGELOG.md'
MINIMUM_EXCLUSIVE_VERSION = (0, 1, 64)
BUNDLE_PLIST = 'apps/desktop/Info.plist'

def stable_version(version):
    if not re.fullmatch(r'(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)', version):
        raise ValueError('release version must be stable major.minor.patch')
    return tuple(map(int, version.split('.')))

def asset_name(target, kind):
    arch = {'aarch64-apple-darwin': 'aarch64', 'x86_64-apple-darwin': 'x64', 'x86_64-pc-windows-msvc': 'x64'}[target]
    if kind == 'installer' and target.endswith('windows-msvc'):
        return f'Chro_{arch}-setup.exe'
    if kind == 'dmg' and target.endswith('apple-darwin'):
        return f'Chro_{arch}.dmg'
    if kind == 'updater' and target.endswith('apple-darwin'):
        return f'Chro_{arch}.app.tar.gz'
    if kind == 'speech-engine' and target == 'aarch64-apple-darwin':
        return f'speech-engine-{target}.dylib'
    raise ValueError(f'unsupported release asset {target}/{kind}')

# Kinds and schema of the application's signed native pack inventory.
NATIVE_PACK_KINDS = ('speech-engine',)

def native_pack_manifest(version, target, artifacts):
    """Inventory for `native-packs-<target>.json`; artifacts are (id, kind, path)."""
    stable_version(version)
    entries = []
    for identity, kind, path in artifacts:
        if kind not in NATIVE_PACK_KINDS:
            raise ValueError(f'unknown native pack kind {kind}')
        data = Path(path).read_bytes()
        entries.append({'id': identity, 'kind': kind, 'file': Path(path).name,
                        'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()})
    if not entries:
        raise ValueError('a native pack inventory needs an artifact')
    return {'schema': 1, 'version': version, 'target': target, 'abi': 1, 'artifacts': entries}

def _private_copy(source, destination):
    data = Path(source).read_bytes()
    descriptor = os.open(destination, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(descriptor, 'wb') as out:
        out.write(data)

def stage_native_packs(manifest_path, cache):
    """Lay out signed packs like the application's verified cache, so the
    signed app can admit them offline. The signature sits beside the manifest."""
    manifest_path = Path(manifest_path)
    manifest = json.loads(manifest_path.read_bytes())
    root = Path(cache) / manifest['version'] / manifest['target']
    previous = os.umask(0o077)
    try:
        root.mkdir(mode=0o700, parents=True)
        for directory in [Path(cache), Path(cache) / manifest['version'], root]:
            os.chmod(directory, 0o700)
        _private_copy(manifest_path, root / 'manifest.json')
        _private_copy(manifest_path.with_name(manifest_path.name + '.minisig'), root / 'manifest.minisig')
        for artifact in manifest['artifacts']:
            directory = Path(cache) / 'engines' / f"abi-{manifest['abi']}" / artifact['sha256']
            directory.mkdir(mode=0o700, parents=True)
            _private_copy(manifest_path.parent / artifact['file'], directory / 'engine')
    finally:
        os.umask(previous)

def check_native_pack_load(answer):
    """The worker's first answer for a missing model. Only the engine's own
    model-open failure proves the signed app admitted and called the pack."""
    try:
        reason = json.loads(answer)['failed']
    except (ValueError, TypeError, KeyError) as error:
        raise ValueError(f'unexpected speech worker answer: {answer!r}') from error
    if not str(reason).startswith('the model could not be opened: '):
        raise ValueError(f'the signed speech engine was not admitted: {reason}')

def release_notes(changelog, version):
    sections = re.split(r'^##\s+v?([^\s]+)[^\n]*\n', changelog, flags=re.M)
    for index in range(1, len(sections), 2):
        if sections[index] == version:
            notes = sections[index + 1].strip()
            if notes:
                return notes
    raise ValueError(f'changelog has no nonempty section for {version}')

def compatibility_feeds(manifests):
    feeds = {}
    for os, targets in [('darwin', ['darwin-aarch64', 'darwin-x86_64']), ('windows', ['windows-x86_64'])]:
        source = manifests[targets[0]]
        if any(manifests[target]['version'] != source['version'] for target in targets):
            raise ValueError('platform versions differ')
        feeds[os] = {'version': source['version'], 'notes': source.get('notes', ''),
                     'disabled': source.get('disabled', False), 'allowDowngrade': source.get('allowDowngrade', False),
                     'platforms': {target: {key: manifests[target][key] for key in ('url', 'signature')} for target in targets}}
    return feeds

def versions(root):
    return {name: tomllib.loads((root / PACKAGES[name]).read_text())['package']['version'] for name in PACKAGES}

def check(root, tag=None):
    found = versions(root)
    if len(set(found.values())) != 1:
        raise ValueError(f'release versions differ: {found}; run scripts/release.py prepare VERSION')
    version = found['app']
    if stable_version(version) <= MINIMUM_EXCLUSIVE_VERSION:
        raise ValueError('release must be newer than the reserved 0.1.64 version')
    bundle = plistlib.loads((root / BUNDLE_PLIST).read_bytes())
    if any(bundle.get(key) != version for key in ('CFBundleVersion', 'CFBundleShortVersionString')):
        raise ValueError('bundle version differs from package version')
    if tag is not None:
        if tag != 'v' + version:
            raise ValueError('tag differs from package version')
    release_notes((root / 'CHANGELOG.md').read_text(), version)
    if (root / DESKTOP_CHANGELOG).read_text() != (root / 'CHANGELOG.md').read_text():
        raise ValueError('bundled desktop changelog differs from root CHANGELOG.md')
    for relative in (NPM_PACKAGE, RELEASE_METADATA):
        if json.loads((root / relative).read_text()).get('version') != version:
            raise ValueError(f'{relative} version differs from package version')
    return version

def atomic_replace(path, expected, replacement):
    mode = path.stat().st_mode & 0o777
    with tempfile.NamedTemporaryFile(mode='w', dir=path.parent, delete=False) as staged:
        temporary = Path(staged.name)
        try:
            os.fchmod(staged.fileno(), mode)
            staged.write(replacement)
            staged.flush()
            os.fsync(staged.fileno())
            if path.read_text() != expected:
                raise ValueError(f'{path} changed while preparing the release')
            os.replace(temporary, path)
        finally:
            temporary.unlink(missing_ok=True)

def prepare(root, version):
    stable_version(version)
    if stable_version(version) <= MINIMUM_EXCLUSIVE_VERSION:
        raise ValueError('release must be newer than the reserved 0.1.64 version')
    release_notes((root / 'CHANGELOG.md').read_text(), version)
    replacements = []
    for name in PACKAGES:
        path = root / PACKAGES[name]
        original = path.read_text()
        replacement, count = re.subn(r'^version = "[^\"]+"', f'version = "{version}"', original, count=1, flags=re.M)
        if count != 1:
            raise ValueError(f'expected one package version in {path}')
        replacements.append((path, original, replacement))
    lock = root / 'Cargo.lock'
    original = lock.read_text()
    text = original
    for name in ('app', 'chro-server', 'cli'):
        text, count = re.subn(r'(\[\[package\]\]\nname = "' + name + r'"\nversion = ")[^\"]+', r'\g<1>' + version, text)
        if count != 1:
            raise ValueError(f'expected one lock entry for {name}')
    replacements.append((lock, original, text))
    path = root / BUNDLE_PLIST
    original = path.read_text()
    bundle = plistlib.loads(original.encode())
    for key in ('CFBundleVersion', 'CFBundleShortVersionString'):
        bundle[key] = version
    replacements.append((path, original, plistlib.dumps(bundle, sort_keys=False).decode()))
    for relative in (NPM_PACKAGE, RELEASE_METADATA):
        path = root / relative
        original = path.read_text()
        data = json.loads(original)
        data['version'] = version
        replacements.append((path, original, json.dumps(data, indent=2) + '\n'))
    path = root / DESKTOP_CHANGELOG
    replacements.append((path, path.read_text(), (root / 'CHANGELOG.md').read_text()))
    for path, expected, replacement in replacements:
        if path.read_text() != expected:
            raise ValueError(f'{path} changed while preparing the release')
    for path, expected, replacement in replacements:
        atomic_replace(path, expected, replacement)
    check(root)

def release_local(root, version):
    current = check(root)
    if stable_version(version) <= stable_version(current):
        raise ValueError('the next release must be newer than the current version')
    if subprocess.check_output(['git', 'status', '--porcelain'], cwd=root).strip():
        raise ValueError('commit curated release notes and other work before preparing a release')
    tag = 'v' + version
    exists = subprocess.run(['git', 'show-ref', '--verify', '--quiet', 'refs/tags/' + tag], cwd=root)
    if exists.returncode != 1:
        raise ValueError(f'cannot create a fresh local tag {tag}')
    prepare(root, version)
    paths = list(PACKAGES.values()) + ['Cargo.lock', BUNDLE_PLIST, NPM_PACKAGE, RELEASE_METADATA, DESKTOP_CHANGELOG]
    subprocess.run(['git', 'add', '--', *paths], cwd=root, check=True)
    subprocess.run(['git', 'commit', '-m', 'Release ' + version], cwd=root, check=True)
    subprocess.run(['git', 'tag', '-a', tag, '-m', 'Release ' + version], cwd=root, check=True)
    print(f'Prepared, committed and tagged {tag} locally; no push was performed.')

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    sub.add_parser('check').add_argument('--tag')
    sub.add_parser('prepare').add_argument('version')
    sub.add_parser('release', help='bump, commit and tag locally; never push').add_argument('version')
    sub.add_parser('tag')
    asset = sub.add_parser('asset-name')
    asset.add_argument('target')
    asset.add_argument('kind', choices=['dmg', 'installer', 'updater', 'speech-engine'])
    pack = sub.add_parser('native-pack-manifest', help='print a native pack inventory')
    pack.add_argument('version')
    pack.add_argument('target')
    pack.add_argument('artifacts', nargs='+', help='id:kind:path')
    stage = sub.add_parser('stage-native-packs', help='stage signed packs as a private cache')
    stage.add_argument('manifest', type=Path)
    stage.add_argument('cache', type=Path)
    sub.add_parser('check-native-pack-load').add_argument('answer')
    notes = sub.add_parser('notes')
    notes.add_argument('version')
    sub.add_parser('compatibility-feeds').add_argument('directory', type=Path)
    args = parser.parse_args()
    if args.command == 'prepare':
        prepare(ROOT, args.version)
        print(f'Prepared {args.version}; review, commit, then run scripts/release.py tag. No push was performed.')
    elif args.command == 'release':
        release_local(ROOT, args.version)
    elif args.command == 'check':
        print(check(ROOT, args.tag))
    elif args.command == 'asset-name':
        print(asset_name(args.target, args.kind))
    elif args.command == 'native-pack-manifest':
        artifacts = [tuple(item.split(':', 2)) for item in args.artifacts]
        print(json.dumps(native_pack_manifest(args.version, args.target, artifacts), indent=2))
    elif args.command == 'stage-native-packs':
        stage_native_packs(args.manifest, args.cache)
    elif args.command == 'check-native-pack-load':
        check_native_pack_load(args.answer)
        print('The signed application admitted and called its signed speech engine.')
    elif args.command == 'notes':
        print(release_notes((ROOT / 'CHANGELOG.md').read_text(), args.version))
    elif args.command == 'compatibility-feeds':
        manifests = {target: json.loads((args.directory / f'latest-{target}.json').read_text()) for target in ('darwin-aarch64', 'darwin-x86_64', 'windows-x86_64')}
        for os, feed in compatibility_feeds(manifests).items():
            (args.directory / f'latest-{os}.json').write_text(json.dumps(feed, indent=2) + '\n')
    elif args.command == 'tag':
        version = check(ROOT)
        check(ROOT, 'v' + version)
        if subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT).strip():
            raise ValueError('commit reviewed release inputs before tagging')
        subprocess.run(['git', 'tag', '-a', 'v' + version, '-m', 'Release ' + version], cwd=ROOT, check=True)
        print(f'Created local tag v{version}; no push was performed.')

if __name__ == '__main__':
    main()
