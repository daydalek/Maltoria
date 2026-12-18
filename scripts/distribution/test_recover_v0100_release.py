# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise the one-shot release guards without any GitHub write."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, HERE / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


recovery = load('recovery', 'recover-v0100-release.py')
publisher = load('publisher', 'publish-ci-release.py')
NEW_TAG = 'b' * 40


class GitHubFixture:
    MARKER = publisher.MARKER
    validate_run = staticmethod(publisher.validate_run)
    source_version = staticmethod(publisher.source_version)
    changelog_entry = staticmethod(publisher.changelog_entry)
    validate_uploaded_assets = staticmethod(publisher.validate_uploaded_assets)

    def __init__(self):
        self.run = {
            'id': int(recovery.RUN_ID), 'event': 'workflow_dispatch',
            'head_branch': 'main', 'status': 'completed', 'conclusion': 'success',
            'path': '.github/workflows/CI.yml', 'head_sha': recovery.COMMIT,
            'repository': {'full_name': recovery.REPOSITORY},
            'head_repository': {'full_name': recovery.REPOSITORY},
            'html_url': recovery.RUN_URL,
        }
        self.ref = recovery.OLD_REF
        self.peeled = recovery.OLD_COMMIT
        self.public = self.draft = None
        self.bad_assets = False
        self.immutable_on_publish = False
        self.events = []

    def api(self, path, missing=False):
        if '/actions/runs/' in path:
            return self.run
        if '/git/ref/tags/' in path:
            return {'ref': recovery.REF, 'object': {'sha': self.ref, 'type': 'tag'}}
        if '/git/tags/' in path:
            return {'sha': self.ref, 'tag': recovery.TAG, 'message': f'Release {recovery.TAG}\n',
                    'object': {'type': 'commit', 'sha': self.peeled}}
        if '/releases/tags/' in path and missing:
            return copy.deepcopy(self.public)
        raise AssertionError(path)

    def find_draft(self, repository, tag):
        assert (repository, tag) == (recovery.REPOSITORY, recovery.TAG)
        return copy.deepcopy(self.draft)

    def prepare_assets(self, root, version, commit):
        assert (version, commit) == (recovery.VERSION, recovery.COMMIT)
        assets = root / 'release'
        assets.mkdir()
        for name in ('first.zip', 'second.deb'):
            (assets / name).write_text(name)
        self.events.append('stage')
        return assets

    def validate_release_assets(self, assets, version):
        assert version == recovery.VERSION
        self.events.append('local-validate')
        if self.bad_assets:
            raise ValueError('bad inventory')
        return {item.name: item.stat().st_size for item in assets.iterdir()}

    def gh(self, *args):
        if args[:2] == ('run', 'download'):
            assert args[2] == recovery.RUN_ID
            self.events.append('download')
        elif args[:2] == ('release', 'create'):
            assert '--verify-tag' in args and self.ref == NEW_TAG
            assert '--draft' in args
            assert self.draft is None and self.public is None
            self.events.append('create')
            self.draft = {
                'id': 1, 'tag_name': recovery.TAG, 'prerelease': True, 'draft': True,
                'body': Path(args[args.index('--notes-file') + 1]).read_text(), 'assets': [],
            }
        elif args[:2] == ('release', 'upload'):
            assert '--clobber' not in args and self.ref == NEW_TAG
            for name in args[5:]:
                path = Path(name)
                upload = asset(path.name, path.read_bytes())
                assert upload['name'] not in {a['name'] for a in self.draft['assets']}
                self.events.append('upload:' + upload['name'])
                self.draft['assets'].append(upload)
        elif args[:2] == ('api', f'{recovery.ROOT_API}/releases/1'):
            assert args[2:] == ('--method', 'PATCH', '-F', 'draft=false')
            self.events.append('publish')
            self.public = self.draft
            self.public['draft'] = False
            self.public['immutable'] = self.immutable_on_publish
            self.draft = None
            return json.dumps(self.public)
        else:
            raise AssertionError(args)

    def lease(self, _source, expect, new_ref):
        assert (self.ref, expect, new_ref) == (recovery.OLD_REF, recovery.OLD_REF, NEW_TAG)
        assert 'local-validate' in self.events
        self.events.append('lease')
        self.ref, self.peeled = NEW_TAG, recovery.COMMIT


def asset(name, contents=None):
    data = contents if contents is not None else name.encode()
    return {'name': name, 'state': 'uploaded', 'size': len(data),
            'digest': 'sha256:' + hashlib.sha256(data).hexdigest()}


class RecoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.source = Path(temp.name)
        (self.source / 'CHANGELOG.md').write_text('## [0.10.0]\n\n- A change\n')
        config = self.source / 'apps/whisky-gpui'
        config.mkdir(parents=True)
        (config / 'version.env').write_text('WHISKY_DEFAULT_VERSION=0.10.0\n')
        self.fixture = GitHubFixture()

    def run_recover(self):
        with patch.object(recovery, 'replacement_tag', return_value=NEW_TAG), \
             patch.object(recovery, 'lease_push', side_effect=self.fixture.lease):
            return recovery.recover(self.fixture, self.source)

    def no_remote_mutations(self):
        self.assertFalse(set(self.fixture.events) - {'download', 'stage', 'local-validate'})

    def moved(self):
        self.fixture.ref, self.fixture.peeled = NEW_TAG, recovery.COMMIT

    def managed_draft(self, *assets):
        self.moved()
        public_notes = recovery.notes_content(self.fixture, self.source)
        self.fixture.draft = {'id': 1, 'tag_name': recovery.TAG, 'prerelease': True,
                              'draft': True, 'body': public_notes, 'assets': list(assets)}

    def test_context_only_permits_exact_push(self):
        env = {'GITHUB_REPOSITORY': recovery.REPOSITORY, 'GITHUB_REF': recovery.BRANCH,
               'GITHUB_EVENT_NAME': 'push', 'GH_TOKEN': 'unit-test-not-a-real-token'}
        recovery.check_context(env)
        for key in env:
            with self.subTest(key=key), self.assertRaises(ValueError):
                recovery.check_context({**env, key: ''})

    def test_wrong_run_never_stages_or_mutates(self):
        for key, incorrect in (
            ('id', 42), ('event', 'push'), ('head_branch', 'side'),
            ('head_sha', '1' * 40), ('conclusion', 'failure'), ('status', 'queued'),
            ('head_repository', {'full_name': 'other/Maltoria'}),
        ):
            with self.subTest(key=key):
                old = self.fixture.run[key]
                self.fixture.run[key] = incorrect
                with self.assertRaises(ValueError):
                    self.run_recover()
                self.fixture.run[key] = old
                self.assertEqual(self.fixture.events, [])

    def test_wrong_ref_and_peeled_commit_never_mutate(self):
        self.fixture.ref = 'a' * 40
        with self.assertRaises(ValueError):
            self.run_recover()
        self.fixture.ref, self.fixture.peeled = recovery.OLD_REF, recovery.COMMIT
        with self.assertRaises(ValueError):
            self.run_recover()
        self.assertEqual(self.fixture.events, [])

    def test_staging_failure_precedes_ref_or_release_mutation(self):
        self.fixture.bad_assets = True
        with self.assertRaisesRegex(ValueError, 'bad inventory'):
            self.run_recover()
        self.no_remote_mutations()
        self.assertEqual(self.fixture.ref, recovery.OLD_REF)

    def test_exact_lease_follows_staging_and_draft_publishes_last(self):
        result = self.run_recover()
        self.assertFalse(result['draft'])
        self.assertEqual(self.fixture.events, [
            *(['download'] * 4), 'stage', 'local-validate', 'lease',
            'create', 'upload:first.zip', 'upload:second.deb', 'publish',
        ])
        self.assertIn(recovery.COMMIT, result['body'])
        self.assertIn(recovery.RUN_URL, result['body'])

    def test_correct_partial_draft_resumes_without_clobber(self):
        self.managed_draft(asset('first.zip'))
        self.run_recover()
        self.assertEqual(self.fixture.events[-2:], ['upload:second.deb', 'publish'])
        self.assertNotIn('lease', self.fixture.events)
        self.assertNotIn('create', self.fixture.events)

    def test_public_exact_result_is_a_read_only_retry(self):
        self.managed_draft(asset('first.zip'), asset('second.deb'))
        self.fixture.public, self.fixture.draft = self.fixture.draft, None
        self.fixture.public['draft'] = False
        user_notes = 'User notes preserved'
        self.fixture.public['body'] = user_notes
        result = self.run_recover()
        self.assertEqual(result['body'], user_notes)
        self.no_remote_mutations()

    def test_immutability_on_publish_is_verified_and_retry_is_read_only(self):
        self.fixture.immutable_on_publish = True
        result = self.run_recover()
        self.assertTrue(result['immutable'])
        self.assertFalse(result['draft'])
        self.assertIn('publish', self.fixture.events)

        self.fixture.events.clear()
        self.assertEqual(self.run_recover(), result)
        self.no_remote_mutations()

    def test_unmanaged_immutable_or_divergent_release_refuses(self):
        for case in ('unmanaged', 'immutable-draft', 'immutable-public-incomplete',
                     'unexpected', 'divergent', 'public-incomplete', 'old-notes'):
            with self.subTest(case=case):
                self.fixture = GitHubFixture()
                self.managed_draft(asset('first.zip'))
                if case == 'unmanaged':
                    self.fixture.draft['body'] = 'Not ours'
                if case == 'immutable-draft':
                    self.fixture.draft['immutable'] = True
                if case == 'unexpected':
                    self.fixture.draft['assets'].append(asset('elsewhere.exe'))
                if case == 'divergent':
                    self.fixture.draft['assets'][0]['digest'] = 'sha256:' + '0' * 64
                if case in ('immutable-public-incomplete', 'public-incomplete', 'old-notes'):
                    self.fixture.public, self.fixture.draft = self.fixture.draft, None
                    self.fixture.public['draft'] = False
                    if case == 'immutable-public-incomplete':
                        self.fixture.public['immutable'] = True
                    if case == 'old-notes':
                        self.fixture.public['body'] = recovery.OLD_COMMIT
                        self.fixture.public['assets'].append(asset('second.deb'))
                with self.assertRaises(ValueError):
                    self.run_recover()
                self.no_remote_mutations()

    def test_existing_release_before_tag_move_is_not_touched(self):
        self.managed_draft()
        self.fixture.ref, self.fixture.peeled = recovery.OLD_REF, recovery.OLD_COMMIT
        with self.assertRaises(ValueError):
            self.run_recover()
        self.assertEqual(self.fixture.ref, recovery.OLD_REF)
        self.no_remote_mutations()

    def test_remote_digest_mismatch_after_upload_never_publishes(self):
        gh = self.fixture.gh

        def corrupting_gh(*args):
            result = gh(*args)
            if args[:2] == ('release', 'upload'):
                self.fixture.draft['assets'][0]['size'] += 1
            return result

        with patch.object(self.fixture, 'gh', side_effect=corrupting_gh), self.assertRaises(ValueError):
            self.run_recover()
        self.assertIsNotNone(self.fixture.draft)
        self.assertNotIn('publish', self.fixture.events)

    def test_actual_git_lease_updates_only_exact_annotated_ref(self):
        repo = self.source / 'source'
        remote = self.source / 'remote'
        for folder in (repo, remote):
            folder.mkdir()
        recovery.git(repo, 'init', '-q')
        recovery.git(remote, 'init', '-q', '--bare')
        recovery.git(repo, '-c', 'user.name=Test', '-c', 'user.email=test@example.com',
                     'commit', '--allow-empty', '-qm', 'first')
        first = recovery.git(repo, 'rev-parse', 'HEAD')

        def tag(commit, message):
            return recovery.git(
                repo, 'mktag',
                data=f'object {commit}\ntype commit\ntag {recovery.TAG}\n'
                     f'tagger Test <test@example.com> 1761000000 +0000\n\n{message}\n',
            )

        old, new, third = [tag(first, name) for name in ('old', 'new', 'third')]
        recovery.git(repo, 'push', '--no-follow-tags', str(remote), f'{old}:{recovery.REF}')
        recovery.lease_push(repo, old, new, remote=str(remote))
        self.assertEqual(recovery.git(remote, 'rev-parse', recovery.REF), new)
        with self.assertRaises(RuntimeError):
            recovery.lease_push(repo, old, third, remote=str(remote))
        self.assertEqual(recovery.git(remote, 'rev-parse', recovery.REF), new)
        self.assertEqual(recovery.git(remote, 'for-each-ref', '--format=%(refname)'), recovery.REF)


if __name__ == '__main__':
    unittest.main()
