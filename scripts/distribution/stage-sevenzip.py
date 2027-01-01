#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Stage official, digest-pinned 7zz and its corresponding source at build time."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import urllib.request

VERSION = '26.06'
BASE = f'https://github.com/ip7z/7zip/releases/download/{VERSION}/'
SOURCE = '7z2606-src.tar.xz'
# SHA-256 from the official release asset inventory, not a mutable download index.
PINS = {
    SOURCE: 'a4e374c8f864f51df48c2cfd0e1413ec3b2ea030deae852d6a655402ebb61ac4',
    '7z2606-linux-arm64.tar.xz': 'edcc408aacce77da5223728f2eceb5e9f6dc713b8a9df934ad21e2a7f7560627',
    '7z2606-linux-x64.tar.xz': '2b539cf067b2ad48e1baa5093dbaa8818b73542d1222a0ffde9dc5f2922ea62e',
    '7z2606-mac.tar.xz': 'b6f17920b4240940461dac8ef4009891881ac44d2a5ead625ede2ec8472185dd',
    '7z2606-mac-x64.tar.xz': '3af68b124052da7fc2a246c96b0bea6a68bfee389baa788f4cead1a133445586',
}
BINARY = {
    ('linux', 'aarch64'): '7z2606-linux-arm64.tar.xz',
    ('linux', 'x86_64'): '7z2606-linux-x64.tar.xz',
    ('macos', 'arm64'): '7z2606-mac.tar.xz',
    ('macos', 'x86_64'): '7z2606-mac-x64.tar.xz',
}


def locked_asset(name, cache, offline):
    expected = PINS[name]
    asset = cache / name
    if asset.is_file():
        data = asset.read_bytes()
        if hashlib.sha256(data).hexdigest() == expected:
            return data
        raise ValueError(f'Corrupt 7-Zip build cache: remove {asset} and fetch the pinned release again')
    if offline:
        raise FileNotFoundError(f'Offline build requires {asset} (SHA-256 {expected})')
    request = urllib.request.Request(BASE + name, headers={'User-Agent': 'Maltoria-build'})
    with urllib.request.urlopen(request, timeout=120) as response:
        data = response.read(8 * 1024 * 1024)
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f'7-Zip release checksum mismatch: {name}')
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=cache, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            stream.write(data)
            stream.flush()
            os.replace(temporary, asset)
        finally:
            temporary.unlink(missing_ok=True)
    return data


def member(archive, name):
    # Never extract a path tree into the checkout; these named inputs are
    # ordinary members of an already SHA-256-verified upstream distribution.
    entry = archive.getmember(name)
    if not entry.isfile():
        raise ValueError(f'Expected a regular archive member: {name}')
    return archive.extractfile(entry).read()


def stage(platform, arch, bundle, cache, offline):
    if platform == 'macos':
        helper = bundle / 'Contents/Helpers/7zz'
        docs = bundle / 'Contents/Resources/ThirdParty/7zip'
    else:
        helper = bundle / 'bin/7zz'
        docs = bundle / 'share/licenses/whisky/7zip'
    if helper.exists() or helper.is_symlink() or docs.exists() or docs.is_symlink():
        raise FileExistsError('Refusing to replace an existing 7-Zip payload')
    archs = ('arm64', 'x86_64') if (platform, arch) == ('macos', 'universal') else (arch,)
    with tempfile.TemporaryDirectory(prefix='maltoria-sevenzip-') as directory:
        slices = []
        notice = None
        for cpu in archs:
            if (platform, cpu) not in BINARY:
                raise ValueError(f'Unsupported 7-Zip target: {platform}/{cpu}')
            data = locked_asset(BINARY[platform, cpu], cache, offline)
            with tarfile.open(fileobj=io.BytesIO(data), mode='r:xz') as archive:
                path = Path(directory) / cpu
                path.write_bytes(member(archive, '7zz'))
                slices.append(path)
                text = member(archive, 'License.txt')
                if notice is not None and text != notice:
                    raise ValueError('7-Zip licenses differ between release slices')
                notice = text
        source = locked_asset(SOURCE, cache, offline)
        with tarfile.open(fileobj=io.BytesIO(source), mode='r:xz') as archive:
            texts = {name: member(archive, 'DOC/' + name) for name in ('copying.txt', 'unRarLicense.txt')}
        binary = slices[0]
        if len(slices) > 1:
            binary = Path(directory) / 'universal'
            subprocess.run(['lipo', '-create', *slices, '-output', binary], check=True)
        if platform == 'macos':
            # Some lipo versions treat a second architecture as another input file.
            for cpu in archs:
                subprocess.run(['lipo', binary, '-verify_arch', cpu], check=True)
        helper.parent.mkdir(parents=True, exist_ok=True)
        docs.mkdir(parents=True)
        helper.write_bytes(binary.read_bytes())
        helper.chmod(0o755)
        for name, data in {**texts, 'License.txt': notice, SOURCE: source}.items():
            (docs / name).write_bytes(data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--platform', choices=('macos', 'linux'), required=True)
    parser.add_argument('--arch', required=True)
    parser.add_argument('--bundle', type=Path, required=True)
    cache = Path(os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache') / 'maltoria-build/sevenzip'
    parser.add_argument('--cache', default=os.environ.get('MALTORIA_7ZIP_CACHE') or cache, type=Path)
    parser.add_argument('--offline', default=os.environ.get('WHISKY_BUILD_OFFLINE') == '1', action='store_true')
    args = parser.parse_args()
    stage(args.platform, args.arch, args.bundle, args.cache, args.offline)


if __name__ == '__main__':
    main()
