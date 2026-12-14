import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from desktop_updates import BASE, Feed, install, installer_tools, publish, selected


class InstallerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=os.getenv('TMPDIR') or '/var/tmp')))
        self.feed = self.enterContext(Feed())
        self.tools = installer_tools(self.root / 'tools', self.feed)
        self.env = dict(HOME=str(self.root), TMPDIR=str(self.root), PATH=str(self.tools),
                        XDG_DATA_HOME=str(self.root / 'data'))

    def release(self, arch):
        uname = self.tools / 'uname'
        uname.unlink()
        uname.write_text(f'#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo {arch};; *) exit 1;; esac\n')
        uname.chmod(0o755)
        return publish(self.root, BASE, arch)

    def check_arch(self, arch, sums):
        assets = self.release(arch)
        self.feed.expect(BASE, assets)
        install(self.env, '--tarball', '--version', 'v' + BASE)
        selected(self.env, BASE)
        stem = f'rex-ox-{BASE}-linux-{arch}'
        self.assertEqual(self.feed.requests, [f'/releases/download/v{BASE}/{name}' for name in
                                             (stem + '.manifest-v1.json', sums, stem + '.tar.gz')])
        # A version probe succeeds even when the next launch fails.
        result = subprocess.run([self.root / '.local/bin/rex-gui'], env=self.env, timeout=5)
        self.assertEqual(result.returncode, 42)

    def test_x86_selection(self):
        self.check_arch('x86_64', 'SHA256SUMS')

    def test_arm_selection(self):
        self.check_arch('aarch64', 'SHA256SUMS-aarch64')

    def test_selected_checks_both_client_versions(self):
        self.feed.expect(BASE, self.release('x86_64'))
        install(self.env, '--tarball', '--version', 'v' + BASE)
        for name in ('rex-gui', 'rex-tui'):
            binary = self.root / '.local/bin' / name
            body = binary.read_text()
            binary.write_text(body.replace(BASE, '9.0.9'))
            with self.assertRaisesRegex(RuntimeError, 'unexpected client version'):
                selected(self.env, BASE)
            binary.write_text(body)

    def test_selected_checks_the_saved_release(self):
        self.feed.expect(BASE, self.release('x86_64'))
        install(self.env, '--tarball', '--version', 'v' + BASE)
        link = self.root / 'data/.rex-ox-installer-v1/current/.previous'
        link.symlink_to('release.aaaaaaaa')
        with self.assertRaisesRegex(RuntimeError, 'wrong rollback record'):
            selected(self.env, BASE, Path('release.bbbbbbbb'))
        link.unlink()
        link.touch()
        with self.assertRaisesRegex(RuntimeError, 'wrong rollback record'):
            selected(self.env, BASE)

    def check_checksum(self, content):
        assets = self.release('x86_64')
        package, archive = assets.popitem()
        assets['SHA256SUMS'].write_text(content.format(package=package))
        self.feed.expect(BASE, assets)
        install(self.env, '--tarball', '--version', 'v' + BASE, failure='checksum does not match')
        self.assertFalse((self.root / '.local/bin/rex-gui').is_symlink())

    def test_missing_checksum_entry(self):
        self.check_checksum('0 *other.tar.gz\n')

    def test_wrong_checksum(self):
        self.check_checksum('0' * 64 + ' *{package}\n')

    def test_corrupt_archive(self):
        assets = self.release('x86_64')
        next(path for name, path in assets.items() if name.endswith('.tar.gz')).write_bytes(b'corrupt')
        self.feed.expect(BASE, assets)
        install(self.env, '--tarball', '--version', 'v' + BASE, failure='SHA-256 check failed')
