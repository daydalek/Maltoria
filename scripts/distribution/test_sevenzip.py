# SPDX-License-Identifier: GPL-3.0-or-later
import hashlib
import importlib.util
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('sevenzip', Path(__file__).with_name('stage-sevenzip.py'))
sevenzip = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sevenzip)


def fixture(**files):
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode='w:xz') as archive:
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            archive.addfile(entry, io.BytesIO(data))
    return output.getvalue()


class SevenZipTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cache = self.root / 'cache'
        self.cache.mkdir()
        self.src = fixture(**{'DOC/copying.txt': b'LGPL', 'DOC/unRarLicense.txt': b'unRAR'})
        self.put(sevenzip.SOURCE, self.src)

    def put(self, name, data):
        (self.cache / name).write_bytes(data)
        lock = patch.dict(sevenzip.PINS, {name: hashlib.sha256(data).hexdigest()})
        lock.start()
        self.addCleanup(lock.stop)

    def test_offline_linux_targets_and_complete_source(self):
        for arch in ('aarch64', 'x86_64'):
            self.put(sevenzip.BINARY['linux', arch],
                     fixture(**{'7zz': arch.encode(), 'License.txt': b'notice', 'unwanted': b'ignore'}))
            bundle = self.root / arch
            with patch('urllib.request.urlopen', side_effect=AssertionError('unexpected network')):
                sevenzip.stage('linux', arch, bundle, self.cache, True)
                with self.assertRaises(FileExistsError):
                    sevenzip.stage('linux', arch, bundle, self.cache, True)
            helper = bundle / 'bin/7zz'
            self.assertEqual((helper.stat().st_mode & 0o777, helper.read_bytes()), (0o755, arch.encode()))
            docs = bundle / 'share/licenses/whisky/7zip'
            self.assertEqual({p.name: p.read_bytes() for p in docs.iterdir()}, {
                sevenzip.SOURCE: self.src, 'copying.txt': b'LGPL', 'unRarLicense.txt': b'unRAR', 'License.txt': b'notice'})

    def test_universal_build_checks_both_preserved_slices_before_install(self):
        for cpu in ('arm64', 'x86_64'):
            self.put(sevenzip.BINARY['macos', cpu], fixture(**{'7zz': cpu.encode(), 'License.txt': b'licenses'}))
        calls = []
        def lipo(cmd, check):
            self.assertTrue(check)
            calls.append(cmd[1] if cmd[1] == '-create' else cmd[2])
            if cmd[1] == '-create':
                self.assertEqual([p.read_bytes() for p in cmd[2:4]], [b'arm64', b'x86_64'])
                cmd[-1].write_bytes(b'both slices')
            else:
                self.assertEqual(cmd[2:], ['-verify_arch', 'arm64', 'x86_64'])
                self.assertEqual(cmd[1].read_bytes(), b'both slices')
        app = self.root / 'Maltoria.app'
        with patch('subprocess.run', side_effect=lipo):
            sevenzip.stage('macos', 'universal', app, self.cache, True)
        self.assertEqual(calls, ['-create', '-verify_arch'])
        self.assertEqual((app / 'Contents/Helpers/7zz').read_bytes(), b'both slices')
        self.assertEqual((app / 'Contents/Resources/ThirdParty/7zip' / sevenzip.SOURCE).read_bytes(), self.src)

    def test_missing_input_offline_and_bad_cached_hash_fail_closed(self):
        name = sevenzip.BINARY['linux', 'x86_64']
        with patch('urllib.request.urlopen', side_effect=AssertionError('unexpected network')):
            with self.assertRaisesRegex(FileNotFoundError, 'Offline build requires'):
                sevenzip.stage('linux', 'x86_64', self.root / 'bundle', self.cache, True)
            (self.cache / name).write_bytes(b'wrong release')
            with self.assertRaisesRegex(ValueError, 'Corrupt'):
                sevenzip.stage('linux', 'x86_64', self.root / 'bundle', self.cache, False)
        self.assertFalse((self.root / 'bundle').exists())

    def test_unverified_download_is_not_published(self):
        name = sevenzip.BINARY['linux', 'aarch64']
        with patch('urllib.request.urlopen', return_value=io.BytesIO(b'bad response')):
            with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
                sevenzip.locked_asset(name, self.cache, False)
        self.assertFalse((self.cache / name).exists())


if __name__ == '__main__':
    unittest.main()
