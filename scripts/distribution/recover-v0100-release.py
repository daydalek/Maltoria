#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Recover one source-only v0.10.0 tag using the exact verified CI run."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

REPOSITORY = 'daydalek/Maltoria'
BRANCH = 'refs/heads/ops/release-v0.10.0-promotion'
VERSION = '0.10.0'
TAG = 'v' + VERSION
REF = 'refs/tags/' + TAG
OLD_REF = '81fdc6c161e08e18bd018a03fdd645fd326a6524'
OLD_COMMIT = '312de9cbc99e1de304aa5fac1b500dabc7aaa654'
COMMIT = 'dc26ac680f2ad4cc2f5ad7f3ba2482e256f4daf2'
RUN_ID = '50201560968'
RUN_URL = f'https://github.com/{REPOSITORY}/actions/runs/{RUN_ID}'
ROOT_API = f'repos/{REPOSITORY}'
DRAFT_MARKER = '<!-- maltoria-v0.10.0-verified-recovery -->'


def git(source, *args, data=None):
    result = subprocess.run(
        ['git', '-C', str(source), *args],
        input=data, capture_output=True, text=True, check=False,
    )
    if result.returncode:
        # Git output from a failing credential or network step is not a
        # safe diagnostic to paste. Never print raw stdout/stderr.
        if args[0] == 'push':
            raise RuntimeError('Exact tag lease or repository permissions rejected the update; inspect refs')
        raise RuntimeError(f'Git {args[0]} failed')
    return result.stdout.strip()


def check_context(env):
    if (env.get('GITHUB_REPOSITORY'), env.get('GITHUB_REF'), env.get('GITHUB_EVENT_NAME')) != (
        REPOSITORY, BRANCH, 'push',
    ):
        raise ValueError('This recovery can run only on its dedicated branch push')
    if not env.get('GH_TOKEN'):
        raise ValueError('Actions repository token unavailable')


def load_trusted(source):
    if git(source, 'rev-parse', 'HEAD') != COMMIT or git(source, 'status', '--porcelain', '--untracked-files=no'):
        raise ValueError('The trusted validator checkout is not the exact clean CI source')
    path = source / 'scripts/distribution/publish-ci-release.py'
    spec = importlib.util.spec_from_file_location('trusted_ci_release', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def validate_run(trusted, run):
    trusted.validate_run(run, REPOSITORY)
    if (
        str(run['id']) != RUN_ID or run['event'] != 'workflow_dispatch'
        or run['head_branch'] != 'main' or run['head_sha'] != COMMIT
        or run['html_url'] != RUN_URL
    ):
        raise ValueError('Workflow provenance differs from the explicitly approved CI run')


def replacement_tag(source):
    # Same annotation text, with Actions as the tagger. The verified commit
    # timestamp makes the object identity deterministic across retry jobs.
    timestamp = git(source, 'show', '-s', '--format=%ct', COMMIT)
    if not timestamp.isdigit():
        raise ValueError('Unexpected verified commit timestamp')
    annotation = (
        f'object {COMMIT}\ntype commit\ntag {TAG}\n'
        f'tagger github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com> {timestamp} +0000\n'
        f'\nRelease {TAG}\n'
    )
    sha = git(source, 'mktag', data=annotation)
    if not re.fullmatch(r'[0-9a-f]{40}', sha):
        raise ValueError('Git did not create an annotated recovery tag object')
    return sha


def lease_push(source, old_ref, new_ref, remote='origin'):
    # Do not introduce --force, --tags, or any other refspec here.
    git(source, 'push', '--porcelain', '--no-follow-tags',
        f'--force-with-lease={REF}:{old_ref}', remote, f'{new_ref}:{REF}')


def inspect_ref(trusted, new_ref):
    ref = trusted.api(f'{ROOT_API}/git/ref/tags/{TAG}')
    obj = ref.get('object', {})
    actual = obj.get('sha')
    if ref.get('ref') != REF or obj.get('type') != 'tag' or actual not in (OLD_REF, new_ref):
        raise ValueError('Release tag is neither the approved original nor this recovery annotation')
    tag = trusted.api(f'{ROOT_API}/git/tags/{actual}')
    expected_commit = OLD_COMMIT if actual == OLD_REF else COMMIT
    if (
        tag.get('sha') != actual or tag.get('tag') != TAG
        or tag.get('object', {}).get('type') != 'commit'
        or tag.get('object', {}).get('sha') != expected_commit
        or tag.get('message') != f'Release {TAG}\n'
    ):
        raise ValueError('Unexpected annotated tag provenance')
    return actual


def notes_content(trusted, source):
    changes = trusted.changelog_entry((source / 'CHANGELOG.md').read_text(), VERSION)
    return (
        f'{trusted.MARKER}\n{DRAFT_MARKER}\nMaltoria {VERSION} (prerelease).\n\n'
        + (changes + '\n\n' if changes else '')
        + '### Downloads\n\n'
        '- macOS: Universal2 (Apple Silicon and Intel) ZIP, ad-hoc signed. '
        'The arm64 ZIP is an identical compatibility copy.\n'
        '- Linux amd64: deb, rpm and AppImage; baseline glibc 2.34. Wine downloads separately.\n'
        '- Source archive, build reports and SHA256SUMS are attached.\n\n'
        f'Source: `{COMMIT}`\n\nVerified CI: {RUN_URL}\n'
    )


def current_release(trusted, notes, assets, inventory, ref_at_target):
    public = trusted.api(f'{ROOT_API}/releases/tags/{TAG}', missing=True)
    draft = trusted.find_draft(REPOSITORY, TAG)
    if public and draft:
        raise ValueError('Ambiguous public and draft releases for the same tag')
    release = public or draft
    if release is None:
        return None
    if release.get('tag_name') != TAG or not isinstance(release.get('id'), int):
        raise ValueError('The release lookup did not identify the intended Release object')
    if not ref_at_target:
        raise ValueError('A Release object unexpectedly exists before the approved tag move')
    if not release['draft']:
        if OLD_COMMIT in (release.get('body') or '') or OLD_REF in (release.get('body') or ''):
            raise ValueError('Published release notes use old provenance; review them separately')
        # An already-complete public Release is read-only, including when
        # repository policy made it immutable at publication.
        trusted.validate_uploaded_assets(release['assets'], assets, inventory)
        return release
    if release.get('immutable'):
        raise ValueError('Refusing to modify an immutable draft')
    if not release.get('prerelease') or release.get('body') != notes:
        raise ValueError('A draft not owned by this recovery already exists')
    names = [item['name'] for item in release['assets']]
    if len(set(names)) != len(names) or not set(names) <= set(inventory):
        raise ValueError('Draft contains divergent or duplicate asset names')
    trusted.validate_uploaded_assets(release['assets'], assets, {name: inventory[name] for name in names})
    return release


def download_and_stage(trusted, source, root):
    version = trusted.source_version((source / 'apps/whisky-gpui/version.env').read_text(), REF)
    if version != VERSION:
        raise ValueError('Verified source declares a different release version')
    for folder, name in (
        ('mac', f'macos-universal-{VERSION}'), ('deb', 'linux-deb'),
        ('rpm', 'linux-rpm'), ('appimage', 'linux-appimage'),
    ):
        trusted.gh('run', 'download', RUN_ID, '--repo', REPOSITORY, '--name', name,
                   '--dir', str(root / folder))
    assets = trusted.prepare_assets(root, VERSION, COMMIT)
    inventory = trusted.validate_release_assets(assets, VERSION)
    return assets, inventory


def recover(trusted, source):
    validate_run(trusted, trusted.api(f'{ROOT_API}/actions/runs/{RUN_ID}'))
    new_ref = replacement_tag(source)
    inspect_ref(trusted, new_ref)
    notes = notes_content(trusted, source)
    with tempfile.TemporaryDirectory(prefix='maltoria-v0100-recovery-') as directory:
        root = Path(directory)
        assets, inventory = download_and_stage(trusted, source, root)
        notes_file = root / 'notes.md'
        notes_file.write_text(notes)

        # All downloads and local validation finished. Recheck immediately
        # before the scoped compare-and-swap of the one annotated ref.
        old = inspect_ref(trusted, new_ref)
        release = current_release(trusted, notes, assets, inventory, old == new_ref)
        if old == OLD_REF:
            lease_push(source, OLD_REF, new_ref)
        if inspect_ref(trusted, new_ref) != new_ref:
            raise ValueError('GitHub has not confirmed the exact replacement tag')
        release = current_release(trusted, notes, assets, inventory, True)
        if release and not release['draft']:
            return release

        if release is None:
            trusted.gh('release', 'create', TAG, '--repo', REPOSITORY, '--verify-tag',
                       '--draft', '--prerelease', '--title', 'Maltoria ' + VERSION,
                       '--notes-file', str(notes_file))
            release = current_release(trusted, notes, assets, inventory, True)
            if release is None or not release['draft']:
                raise ValueError('The expected recovery draft was not found')

        release_id = release['id']
        existing = {item['name'] for item in release['assets']}
        missing = sorted(set(inventory) - existing)
        if missing:
            trusted.gh('release', 'upload', TAG, '--repo', REPOSITORY,
                       *(str(assets / name) for name in missing))
        draft = current_release(trusted, notes, assets, inventory, True)
        if not draft or not draft['draft'] or draft['id'] != release_id:
            raise ValueError('The verified draft Release changed during upload')
        trusted.validate_uploaded_assets(draft['assets'], assets, inventory)
        if inspect_ref(trusted, new_ref) != new_ref:
            raise ValueError('The exact release tag did not survive upload')
        result = json.loads(trusted.gh('api', f'{ROOT_API}/releases/{release_id}', '--method',
                                       'PATCH', '-F', 'draft=false'))
        if result['id'] != release_id or result['draft']:
            raise ValueError('GitHub did not confirm publishing the verified draft')
        final = current_release(trusted, notes, assets, inventory, True)
        if not final or final['draft'] or final['id'] != release_id or inspect_ref(trusted, new_ref) != new_ref:
            raise ValueError('Published release identity or annotated tag differs after publication')
        return final


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', required=True, type=Path)
    args = parser.parse_args()
    check_context(os.environ)
    release = recover(load_trusted(args.source), args.source)
    print(f'Verified {TAG} from {RUN_URL}: {release["html_url"]}')
