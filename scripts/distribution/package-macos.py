#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Package a verified macOS GPUI Maltoria.app into release ZIP, source archive and checksums."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def digest(path: Path) -> str:
    h = hashlib.sha256()
    with path.open('rb') as stream:
        while chunk := stream.read(65536):
            h.update(chunk)
    return h.hexdigest()


def verify_lunahook(app: Path) -> None:
    payload = app / 'Contents/Resources/LunaHook'
    if payload.exists() or os.environ.get('MALTORIA_REQUIRE_LUNAHOOK') == '1':
        spec = importlib.util.spec_from_file_location('lunahook', ROOT / 'scripts/stage-lunahook-payload.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        module.verify(payload)


def verify_app(app: Path, version: str) -> None:
    if not app.is_dir():
        raise FileNotFoundError(f"App bundle not found: {app}")

    info_path = app / 'Contents/Info.plist'
    if not info_path.is_file():
        raise FileNotFoundError(f"Info.plist not found in {app}")

    info = plistlib.loads(info_path.read_bytes())
    if app.name != 'Maltoria.app' or info.get('CFBundleIdentifier') != 'com.daydalek.Maltoria' \
            or info.get('CFBundleExecutable') != 'whisky-gpui':
        raise ValueError('Unexpected Maltoria application bundle name, identifier or executable')
    app_version = info.get('CFBundleShortVersionString')
    if app_version != version:
        raise ValueError(f"Version mismatch in Info.plist: expected {version}, got {app_version}")

    executable = app / 'Contents/MacOS/whisky-gpui'
    if not executable.is_file():
        raise FileNotFoundError(f"Main executable not found: {executable}")

    required_resources = (
        'whisky-bridge',
        'cabextract',
        'winetricks',
        'verbs.txt',
        'AppIcon.icns',
        'WhiskyKit_WhiskyKit.bundle',
        'WhiskyCore_WhiskyCore.bundle',
    )
    for res in required_resources:
        res_path = app / 'Contents/Resources' / res
        if not res_path.exists():
            raise FileNotFoundError(f"Missing required resource in app bundle: {res}")

    for name in ('License.txt', 'copying.txt', 'unRarLicense.txt', '7z2606-src.tar.xz'):
        if not (app / 'Contents/Resources/ThirdParty/7zip' / name).is_file():
            raise FileNotFoundError(f'Missing 7-Zip license/source: {name}')
    if not os.access(app / 'Contents/Helpers/7zz', os.X_OK):
        raise ValueError('Missing executable 7-Zip helper')

    mach_o_binaries = [
        executable,
        app / 'Contents/Helpers/7zz',
        app / 'Contents/Resources/whisky-bridge',
        app / 'Contents/Resources/cabextract',
    ]
    realcugan_helper = app / 'Contents/Resources/realcugan-helper'
    if realcugan_helper.is_file():
        mach_o_binaries.append(realcugan_helper)
    for binary in mach_o_binaries:
        archs = set(subprocess.check_output(['lipo', '-archs', str(binary)], text=True).split())
        if not {'arm64', 'x86_64'}.issubset(archs):
            raise ValueError(f"Expected universal2 (arm64 + x86_64) for {binary.name}, got: {' '.join(sorted(archs))}")

    subprocess.run(['codesign', '--verify', '--deep', '--strict', str(app)], check=True)


def package(app: Path, version: str, output: Path, build_number: int = 1) -> None:
    verify_app(app, version)
    output.mkdir(parents=True, exist_ok=True)

    archive_name = f"Maltoria-{version}-universal.zip"
    archive_path = output / archive_name
    if archive_path.exists():
        archive_path.unlink()

    print(f"Creating release archive: {archive_path}")
    subprocess.run(['ditto', '-c', '-k', '--sequesterRsrc', '--keepParent', str(app), str(archive_path)], check=True)

    with tempfile.TemporaryDirectory(prefix="whisky-zip-check-") as tmpdir:
        subprocess.run(['ditto', '-x', '-k', str(archive_path), tmpdir], check=True)
        extracted_app = Path(tmpdir) / 'Maltoria.app'
        subprocess.run(['codesign', '--verify', '--deep', '--strict', str(extracted_app)], check=True)
        verify_lunahook(extracted_app)

    sources_name = f"Maltoria-{version}-sources.tar.gz"
    sources_path = output / sources_name
    print(f"Archiving release sources: {sources_path}")
    subprocess.run([
        'git', '-C', str(ROOT), 'archive',
        f'--prefix=Maltoria-{version}/',
        '--format=tar.gz',
        '-o', str(sources_path),
        'HEAD',
    ], check=True)

    commit = subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip()
    checkout_dirty = bool(subprocess.check_output(['git', '-C', str(ROOT), 'status', '--porcelain'], text=True).strip())

    build_info = {
        'app_version': version,
        'build_number': build_number,
        'architecture': 'universal',
        'ui': 'gpui',
        'commit': commit,
        'checkout_dirty': checkout_dirty,
        'signing': 'ad-hoc',
        'notarized': False,
        'runtime': 'downloaded separately from the Wine runtime channel',
    }
    (output / 'build-info.json').write_text(json.dumps(build_info, indent=2) + '\n')

    release_notes = f"""Maltoria {version} for macOS Universal2 (Apple Silicon & Intel, GPUI).

Download {archive_name}, extract Maltoria.app and drag it into Applications.
The app downloads CrossOver-based GE Wine Libraries separately on first setup.
Requires macOS 15+ (Apple Silicon requires Rosetta 2 for Wine; Intel runs Wine natively).
Source code is included in {sources_name}.
Third-party licenses, source attribution, and cabextract source are included in
Maltoria.app/Contents/Resources/ThirdParty/ and THIRD-PARTY-NOTICES.md.

This build uses an ad-hoc signature. Apple notarization is pending; macOS Gatekeeper may require additional approval on first launch.
"""
    (output / 'RELEASE-NOTES.md').write_text(release_notes)

    items_to_hash = [archive_name, sources_name, 'build-info.json', 'RELEASE-NOTES.md']
    lines = []
    for item in items_to_hash:
        item_path = output / item
        lines.append(f"{digest(item_path)}  {item}\n")
    (output / 'SHA256SUMS').write_text(''.join(lines))
    print(f"Release assets ready in {output}:")
    for item in items_to_hash + ['SHA256SUMS']:
        print(f"  - {item}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--app', type=Path, required=True, help='Path to Maltoria.app')
    parser.add_argument('--version', type=str, required=True, help='Release version X.Y.Z')
    parser.add_argument('--output', type=Path, required=True, help='Output directory for release assets')
    parser.add_argument('--build-number', type=int, default=1, help='Build number')
    args = parser.parse_args()
    package(args.app.resolve(), args.version, args.output.resolve(), args.build_number)


if __name__ == '__main__':
    main()
