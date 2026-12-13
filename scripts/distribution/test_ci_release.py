#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Guard release provenance, inventories and checksums before publishing."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('ci_release', Path(__file__).with_name('publish-ci-release.py'))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)
COMMIT = 'a' * 40


class CIReleaseTests(unittest.TestCase):
    def test_changelog_excerpt_uses_the_exact_release_section(self):
        changelog = '## [Unreleased]\n\nNext\n\n## [0.6.2] - 2026-11-22\n\n### Added\n- Tags\n\n## [0.6.1]\n\nOld\n'
        self.assertEqual('### Added\n- Tags', release.changelog_entry(changelog, '0.6.2'))
        self.assertEqual('', release.changelog_entry(changelog, '0.6.3'))

    def test_only_successful_same_repository_packaging_runs_can_publish(self):
        run = dict(status='completed', conclusion='success', event='workflow_dispatch', head_branch='main',
                   path='.github/workflows/CI.yml', head_sha=COMMIT,
                   repository={'full_name': 'owner/repo'}, head_repository={'full_name': 'owner/repo'})
        self.assertIsNone(release.validate_run(run, 'owner/repo'))
        self.assertEqual('v0.6.0', release.validate_run(dict(run, event='push', head_branch='v0.6.0'), 'owner/repo'))
        for key, value in [('conclusion', 'failure'), ('event', 'pull_request'),
                           ('event', 'push'), ('head_branch', 'feature'), ('head_branch', 'v0.6.0'),
                           ('head_repository', {'full_name': 'fork/repo'}), ('path', 'other.yml')]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                release.validate_run(dict(run, **{key: value}), 'owner/repo')

    def fixtures(self, root):
        mac = root / 'mac'
        mac.mkdir()
        records = {}
        for name in ['Maltoria-0.6.0-universal.zip', 'Maltoria-0.6.0-sources.tar.gz',
                     'RELEASE-NOTES.md', 'build-info.json']:
            data = b'fixture'
            if name == 'build-info.json':
                data = json.dumps(dict(app_version='0.6.0', architecture='universal',
                                       commit=COMMIT, checkout_dirty=False)).encode()
            (mac / name).write_bytes(data)
            records[name] = hashlib.sha256(data).hexdigest()
        (mac / 'SHA256SUMS').write_text(''.join(f'{digest}  {name}\n' for name, digest in records.items()))
        names = {'deb': 'maltoria_0.6.0_amd64.deb', 'rpm': 'maltoria-0.6.0-1.x86_64.rpm',
                 'appimage': 'Maltoria-0.6.0-x86_64.AppImage'}
        assets = [dict(format=fmt, name=names[fmt],
                       sha256=hashlib.sha256(fmt.encode()).hexdigest()) for fmt in ('deb', 'rpm', 'appimage')]
        report = dict(passed=True, version='0.6.0', sourceCommit=COMMIT,
                      sourceTreeDirty=False, architecture='x86_64', assets=assets)
        for asset in assets:
            directory = root / asset['format']
            directory.mkdir()
            (directory / asset['name']).write_bytes(asset['format'].encode())
            (directory / 'packages.json').write_text(json.dumps(report))
            (directory / 'elf-abi.json').write_text('{}')

    def test_verified_platform_assets_have_separate_checksum_manifests(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.fixtures(root)
            output = release.prepare_assets(root, '0.6.0', COMMIT)
            self.assertTrue((output / 'SHA256SUMS-linux-amd64').is_file())
            self.assertTrue((output / 'SHA256SUMS-macos-universal').is_file())
            self.assertTrue((output / 'SHA256SUMS-macos-arm64').is_file())
            self.assertEqual(3, sum(len(list(output.glob('*.' + fmt))) for fmt in ('deb', 'rpm', 'AppImage')))

    def test_arm64_alias_is_byte_identical_and_passes_the_final_contract(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.fixtures(root)
            output = release.prepare_assets(root, '0.6.0', COMMIT)
            alias = output / 'Maltoria-0.6.0-arm64.zip'
            self.assertEqual((output / 'Maltoria-0.6.0-universal.zip').read_bytes(), alias.read_bytes())
            inventory = release.validate_release_assets(output, '0.6.0')
            self.assertIn('Maltoria-0.6.0-arm64.zip', inventory)
            self.assertEqual({'Maltoria-0.6.0-arm64.zip'},
                             {line.split(maxsplit=1)[1] for line in
                              (output / 'SHA256SUMS-macos-arm64').read_text().splitlines()})

    def test_arm64_alias_checksum_tampering_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.fixtures(root)
            output = release.prepare_assets(root, '0.6.0', COMMIT)
            (output / 'Maltoria-0.6.0-arm64.zip').write_bytes(b'tampered')
            with self.assertRaises(ValueError):
                release.validate_release_assets(output, '0.6.0')

    def test_wrong_commit_dirty_source_and_tampered_payload_are_rejected(self):
        for mutation in ('commit', 'dirty', 'bytes'):
            with self.subTest(mutation=mutation), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                self.fixtures(root)
                if mutation == 'bytes':
                    (root / 'rpm/maltoria-0.6.0-1.x86_64.rpm').write_bytes(b'tampered')
                else:
                    path = root / 'deb/packages.json'
                    report = json.loads(path.read_text())
                    report['sourceCommit' if mutation == 'commit' else 'sourceTreeDirty'] = 'b' * 40 if mutation == 'commit' else True
                    path.write_text(json.dumps(report))
                with self.assertRaises(ValueError):
                    release.prepare_assets(root, '0.6.0', COMMIT)

    def test_artifact_paths_cannot_escape_or_follow_symlinks(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / 'file').write_bytes(b'fixture')
            (root / 'alias').symlink_to(root / 'file')
            for name in ('../file', 'alias'):
                with self.assertRaises(ValueError):
                    release.verify_file(root, name, hashlib.sha256(b'fixture').hexdigest())

    def test_source_version_matches_canonical_release_tag(self):
        declaration = 'WHISKY_DEFAULT_VERSION=0.6.0\n'
        self.assertEqual('0.6.0', release.source_version(declaration, 'refs/tags/v0.6.0'))
        for ref in ('refs/tags/v0.6.1', 'refs/tags/v00.6.0', 'refs/tags/linux-v0.6.0'):
            with self.assertRaises(ValueError):
                release.source_version(declaration, ref)
        for version in ('0.06.0', '0.6.4294967296', '0.6.0-rc.1'):
            with self.assertRaises(ValueError):
                release.source_version('WHISKY_DEFAULT_VERSION=' + version)

    def test_final_contract_rejects_missing_duplicate_tampered_and_wrong_version_assets(self):
        for mutation in ('missing', 'duplicate', 'tampered', 'wrong_version'):
            with self.subTest(mutation=mutation), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                self.fixtures(root)
                output = release.prepare_assets(root, '0.6.0', COMMIT)
                checksums = output / 'SHA256SUMS-linux-amd64'
                package = output / 'maltoria_0.6.0_amd64.deb'
                if mutation == 'missing':
                    package.unlink()
                elif mutation == 'duplicate':
                    line, *_ = checksums.read_text().splitlines()
                    checksums.write_text(checksums.read_text() + line + '\n')
                elif mutation == 'tampered':
                    package.write_bytes(b'tampered')
                else:
                    package.rename(output / 'maltoria_0.7.0_amd64.deb')
                with self.assertRaises(ValueError):
                    release.validate_release_assets(output, '0.6.0')

    def test_uploaded_draft_must_agree_with_verified_local_assets(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.fixtures(root)
            output = release.prepare_assets(root, '0.6.0', COMMIT)
            inventory = release.validate_release_assets(output, '0.6.0')
            uploaded = [dict(name=name, state='uploaded', size=size,
                             digest='sha256:' + release.sha256_file(output / name))
                        for name, size in inventory.items()]
            release.validate_uploaded_assets(uploaded, output, inventory)
            uploaded[0]['digest'] = 'sha256:' + '0' * 64
            with self.assertRaises(ValueError):
                release.validate_uploaded_assets(uploaded, output, inventory)

    def test_final_contract_rejects_installable_packages_over_one_gib(self):
        for name in ('Maltoria-0.6.0-universal.zip', 'Maltoria-0.6.0-x86_64.AppImage',
                     'maltoria_0.6.0_amd64.deb', 'maltoria-0.6.0-1.x86_64.rpm'):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                self.fixtures(root)
                output = release.prepare_assets(root, '0.6.0', COMMIT)
                with (output / name).open('r+b') as package:
                    package.truncate((1 << 30) + 1)
                with self.assertRaisesRegex(ValueError, 'Installable package exceeds the app updater size limit'):
                    release.validate_release_assets(output, '0.6.0')


if __name__ == '__main__':
    unittest.main()
