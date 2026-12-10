#!/usr/bin/env python3
"""Exercise the explicit signed update and offline recovery paths."""

import errno
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
import zlib
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_install_status as install_status
from release_manifest import KINDS, parse_manifest
from release_ownership import receipt_bytes

signed = runpy.run_path(str(SCRIPTS / "test-signed-install.py"))
A, B, C, D = "1.2.3", "1.2.10", "1.3.0", "1.4.0"
APP = signed["APP"]
ARCH = os.uname().machine
RECEIPT = ".rex-ox-install-v1.json"
STORE = ".rex-ox-releases-v1"
COMMIT = "a" * 40
CLIENT = r'''
#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
    char *client = strrchr(argv[0], '/') + 1;
    if (argc == 2 && !strcmp(argv[1], "--version")) {
        printf("%s %s (%.7s)\n", client, VERSION, COMMIT);
        return 0;
    }
    if (FAIL) return 19;
    printf("opened %s %s\n", client, VERSION);
    return 0;
}
'''

# Only the fixture renderer inserts these hooks. The shipped candidate has no
# environment switch for changing the verifier or interrupting commit steps.
HOOKS = r'''
import signal
counts = {}

def event(when, op, name):
    if os.path.basename(name).startswith('.rex-ox-link-'):
        name = 'entry-temp'
    if name.startswith('ready-'):
        name = 'reserved-pointer'
    key = f'{when}:{op}:{name}'
    counts[key] = counts.get(key, 0) + 1
    step = f'{key}:{counts[key]}'
    target = os.environ.get('REX_TEST_STEP')
    if step == target or not os.environ.get('REX_TEST_TARGET_ONLY'):
        with open(os.environ['REX_TEST_EVENTS'], 'a') as log:
            print(step, file=log)
    if step != target:
        return
    fault = os.environ['REX_TEST_FAULT']
    if fault == 'kill':
        os.kill(os.getpid(), signal.SIGKILL)
    if fault == 'pause':
        # Signal on one inherited pipe, then wait until the test closes the
        # other. Neither side gives up on a clock.
        ready, resume = map(int, os.environ['REX_TEST_PAUSE'].split(','))
        os.write(ready, b'.')
        os.close(ready)
        os.read(resume, 1)
        os.close(resume)
        return
    raise OSError(getattr(errno, fault), 'injected fixture failure')


def wrap(op, name_of):
    original = getattr(os, op)
    def call(*args, **kwargs):
        name = name_of(*args)
        event('before', op, name)
        value = original(*args, **kwargs)
        event('after', op, name)
        return value
    setattr(os, op, call)

wrap('replace', lambda src, dst: dst)
wrap('symlink', lambda target, dst: dst)
wrap('stat', lambda path, *args: str(path))
def fsync_name(fd):
    return os.path.basename(os.readlink(f'/proc/self/fd/{fd}'))

wrap('fsync', lambda fd: fsync_name(fd))
wrap('write', lambda fd, data: os.path.basename(os.readlink(f'/proc/self/fd/{fd}')))
original_write = generations.write_state

def write_state(fd, name, *args):
    label = 'transaction' if name.startswith('plan-') else name
    event('before', 'write_state', label)
    original_write(fd, name, *args)
    event('after', 'write_state', label)

generations.write_state = write_state
'''


def write_asset(path, root, files):
    with tarfile.open(path, "w:gz", format=tarfile.GNU_FORMAT) as stream:
        for directory in sorted({str(parent) for name in files for parent in Path(root, name).parents} - {"."}):
            entry = tarfile.TarInfo(directory)
            entry.type, entry.mode = tarfile.DIRTYPE, 0o755
            stream.addfile(entry)
        for name, (mode, data) in files.items():
            entry = tarfile.TarInfo(f"{root}/{name}")
            entry.mode, entry.size = mode, len(data)
            stream.addfile(entry, io.BytesIO(data))


class GenerationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        root = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="rex-ox-client-fixtures-")))
        cls.clients = {}
        for version, fail, commit in ((A, False, COMMIT), (B, False, COMMIT), (B, True, COMMIT),
                                      (B, False, "b" * 40), (C, False, COMMIT), (D, False, COMMIT)):
            executable = root / f"{version}-{fail}-{commit[0]}"
            subprocess.run(["cc", "-x", "c", "-", f'-DVERSION="{version}"', f'-DCOMMIT="{commit}"',
                            f"-DFAIL={int(fail)}", "-o", executable], input=CLIENT, text=True, check=True)
            cls.clients[version, fail, commit] = executable.read_bytes()

    def setUp(self):
        self.fixture = signed["SignedInstallTests"]()
        self.addCleanup(self.fixture.doCleanups)
        self.fixture.setUp()
        self.f = self.fixture
        self.injected = self.f.root / "injected.sh"
        script = self.f.installer.read_text()
        # The fallback keeps the first regression test runnable against draft 5.
        self.injected.write_text(script.replace("\n\nRELEASES = ", "\n" + HOOKS + "\n\nRELEASES = ")
                                 if "import release_generations" in script else script)
        self.events = self.f.root / "events"
        self.env = self.f.env
        self.env.update(REX_TEST_EVENTS=str(self.events), REX_TEST_ARCH=ARCH)

    @property
    def store(self):
        return self.f.bin / STORE

    def release(self, version, *, broken=False, wrong_build=False, arch=ARCH, substitute=False):
        root = f"rex-ox-{version}-linux-{arch}"
        files = signed["PAYLOAD_FIXTURE"](arch)
        for name in ("bin/rex-gui", "bin/rex-tui"):
            key = (version, broken, "b" * 40 if wrong_build and name.endswith("rex-tui") else COMMIT)
            files[name] = (0o755, self.clients[key])
        # Make the external assets distinguishable too, so preserving old
        # asset copies instead of switching them cannot pass the tree checks.
        for path, (mode, content) in files.items():
            if path.endswith(".png"):
                text = f"Fixture\0{version}".encode()
                chunk = b"tEXt" + text
                marked = content[:-12] + struct.pack(">I", len(text)) + chunk
                files[path] = (mode, marked + struct.pack(">I", zlib.crc32(chunk)) + content[-12:])
            elif path.endswith(".desktop"):
                files[path] = (mode, content + f"X-Fixture={version}\n".encode())
            elif path.startswith(("share/doc/", "share/licenses/")):
                files[path] = (mode, content + f"\n{version} {substitute}\n".encode())
        archive = self.f.release / f"{root}.tar.gz"
        metadata = self.f.release / f"{root}.manifest-v1.json"
        write_asset(archive, root, files)
        assets = [{"kind": "tar", "name": archive.name, "sha256": hashlib.sha256(archive.read_bytes()).hexdigest(),
                   "min_glibc": "2.17"}]
        if "rpm" in KINDS[arch]:
            assets.append({"kind": "rpm", "name": f"rex-ox-{version}-1.{arch}.rpm", "sha256": "c" * 64,
                           "min_glibc": "2.17"})
        metadata.write_text(json.dumps({"schema": 1, "product": "rex-ox", "version": version, "commit": COMMIT,
                                        "arch": arch, "assets": assets}))
        self.f.sign(metadata)
        return metadata, archive, files

    def run_cmd(self, *args, version=None, ok=True, step=None, fault=None):
        if version:
            self.env["REX_TEST_TAG"] = f"v{version}"
        self.events.unlink(missing_ok=True)
        self.env.update({"REX_TEST_STEP": step or "", "REX_TEST_FAULT": fault or ""})
        result = self.f.run_installer(*args, installer=self.injected if step else None)
        if ok:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
        return result

    def update(self, version, **kwargs):
        return self.run_cmd("--update", f"v{version}", version=version, **kwargs)

    def assert_clients(self, version, bin_dir=None):
        for name in ("rex-gui", "rex-tui"):
            path = (bin_dir or self.f.bin) / name
            result = subprocess.run([path], env=self.env, check=True, capture_output=True, text=True)
            self.assertEqual(result.stdout.strip(), f"opened {name} {version}")

    def assert_tree(self, files, *, generation=True):
        for name, (_, data) in files.items():
            if name.startswith("bin/"):
                path = self.f.bin / Path(name).name
            elif name.endswith(("README.md", "CHANGELOG.md")):
                if not generation:
                    continue
                path = self.store / "current/payload" / name
            else:
                path = self.f.data / name.removeprefix("share/")
            if name.endswith(".desktop"):
                data = data.replace(b"Exec=rex-gui", f'Exec="{self.f.bin}/rex-gui"'.encode())
            self.assertEqual(path.read_bytes(), data, name)
        first, second = (p / RECEIPT for p in (self.f.bin, self.f.data))
        self.assertEqual(stat.S_IMODE(first.stat().st_mode), 0o600)
        self.assertEqual(first.read_bytes(), second.read_bytes())

    def floor(self):
        state = self.store / "current/receipt.json"
        return json.loads(state.read_bytes())["floor"] if state.exists() else None

    def custom_icon(self):
        path = self.f.data / f"icons/hicolor/scalable/apps/{APP}.svg"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"my icon")
        return path

    def test_fixture_manifests_parse_for_both_architectures(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                metadata, _, _ = self.release(A, arch=arch)
                parse_manifest(metadata.read_bytes(), version=A, arch=arch, commit=COMMIT)

    def test_owned_tarball_can_update(self):
        _, _, files_a = self.release(A)
        _, _, files_b = self.release(B)
        self.run_cmd(f"v{A}", version=A)
        self.assert_clients(A)
        self.assert_tree(files_a, generation=False)
        custom = self.custom_icon()
        self.update(B)
        self.assert_clients(B)
        self.assert_tree(files_b)
        self.assertEqual(custom.read_bytes(), b"my icon")
        self.assertIn("--confirm", self.run_cmd("--status").stdout)
        self.run_cmd("--confirm")
        self.assertNotIn("--confirm", self.run_cmd("--status").stdout)
        self.run_cmd("--rollback")
        self.assertEqual(self.f.requests(), [])
        self.assert_clients(A)
        self.assert_tree(files_a, generation=False)
        self.assertEqual(self.floor()["version"], B)
        self.assertEqual(custom.read_bytes(), b"my icon")

    def test_replays_and_substitution_never_request_archive(self):
        self.release(A)
        _, _, files_b = self.release(B)
        self.update(A)
        self.update(B)
        self.assert_tree(files_b)
        self.assertIn("Nothing changed", self.update(B).stdout)
        self.assertEqual(len(self.f.requests()), 2)
        self.run_cmd("--rollback")
        self.assertEqual(self.f.requests(), [])
        self.assertIn("Nothing changed", self.update(B).stdout)
        self.assertIn("older", self.update(A, ok=False).stderr)
        self.assertEqual(len(self.f.requests()), 2)
        self.release(B, substitute=True)
        self.assertIn("different files", self.update(B, ok=False).stderr)
        self.assertEqual(len(self.f.requests()), 2)
        self.assert_clients(A)
        self.assertEqual(self.floor()["version"], B)

    def test_rejection_before_writes_and_before_executing_candidate(self):
        _, _, files_a = self.release(A)
        self.update(A)
        original = self.floor()
        metadata, archive, _ = self.release(B)
        manifest_bytes = metadata.read_bytes()
        metadata.write_bytes(manifest_bytes + b"\n")
        self.assertIn("signature did not verify", self.update(B, ok=False).stderr)
        metadata.write_bytes(manifest_bytes)
        archive.write_bytes(archive.read_bytes() + b"tampering")
        self.assertIn("asset digest does not match", self.update(B, ok=False).stderr)
        self.release(B)
        manifest = json.loads(metadata.read_bytes())
        manifest["arch"] = "aarch64" if ARCH == "x86_64" else "x86_64"
        metadata.write_text(json.dumps(manifest))
        self.f.sign(metadata)
        self.assertIn("does not match the requested release", self.update(B, ok=False).stderr)
        self.assertEqual(len(self.f.requests()), 2)
        self.assert_clients(A)
        self.assert_tree(files_a)
        self.assertEqual(self.floor(), original)

    def test_bad_commit_and_runnable_preflight_not_enough(self):
        self.release(A)
        self.release(B, wrong_build=True)
        self.update(A)
        self.assertIn("expected build", self.update(B, ok=False).stderr)
        self.assert_clients(A)
        self.release(B, broken=True)
        self.update(B)
        for name in ("rex-gui", "rex-tui"):
            self.assertEqual(subprocess.run([self.f.bin / name], env=self.env).returncode, 19)
        (self.f.tools / "curl").unlink()
        self.run_cmd("--rollback")
        self.assert_clients(A)
        self.assertEqual(self.floor()["version"], B)

    def test_no_destination_escape_or_source_takeover(self):
        self.release(A)
        self.release(B)
        outside = self.f.root / "outside"
        outside.mkdir()
        self.f.data.symlink_to(outside)
        self.update(A, ok=False)
        self.assertFalse(self.f.requests())
        self.f.data.unlink()
        self.update(A)
        entry = self.f.bin / "rex-tui"
        entry.unlink()
        entry.symlink_to(outside / "rex-tui")
        self.update(B, ok=False)
        self.assertFalse(self.f.requests())
        self.assertEqual(list(outside.iterdir()), [])
        (self.f.tools / "flock").symlink_to(shutil.which("flock"))
        legacy = subprocess.run(["/bin/sh", SCRIPTS / "fixtures/install-checksum-release.sh", f"v{B}"], env=self.env,
                                capture_output=True, text=True)
        self.assertNotEqual(legacy.returncode, 0)
        self.assertIn("reserved for a managed install", legacy.stderr)
        self.assertFalse(self.f.requests())

    def test_pending_requires_confirmation_before_later_update(self):
        for version in (A, B, C):
            self.release(version)
        self.update(A)
        self.update(B)
        self.assertIn("--confirm or --rollback", self.update(C, ok=False).stderr)
        self.assertEqual(len(self.f.requests()), 2)
        self.assert_clients(B)
        self.run_cmd("--confirm")
        self.update(C)
        self.assert_clients(C)
        self.run_cmd("--rollback")
        self.assert_clients(B)
        self.assertEqual(self.floor()["version"], C)

    def test_concurrent_updates_serialize_before_requests(self):
        self.release(A)
        self.release(B)
        self.update(A)
        paused, ready = os.pipe()
        resume, release = os.pipe()
        self.addCleanup(os.close, paused)
        env = {**self.env, "REX_TEST_TAG": f"v{B}", "REX_TEST_PAUSE": f"{ready},{resume}",
               "REX_TEST_STEP": "before:replace:current:1", "REX_TEST_FAULT": "pause"}
        command = ["/bin/sh", self.injected, "--update", f"v{B}"]
        try:
            first = subprocess.Popen(command, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                     pass_fds=(ready, resume))
        except BaseException:
            os.close(release)
            raise
        finally:
            os.close(ready)
            os.close(resume)
        with first:
            try:
                # One byte at the paused step, or end of file if the installer exits first.
                self.assertEqual(os.read(paused, 1), b".")
                requests = self.f.requests()
                another_home = self.f.root / "different home"
                another_home.mkdir()
                for other in (env, {**env, "HOME": str(another_home), "REX_OX_BIN": str(self.f.bin)}):
                    second = subprocess.run(command, env=other, text=True, capture_output=True, timeout=15)
                    self.assertNotEqual(second.returncode, 0)
                    self.assertIn("Another install", second.stderr)
                    self.assertEqual(self.f.requests(), requests)
                self.assert_clients(A)
            finally:
                os.close(release)
            stdout, stderr = first.communicate(timeout=15)
            self.assertEqual(first.returncode, 0, stdout + stderr)
        self.assert_clients(B)

    def checksum_download(self, archive, *, pause=None):
        sidecar = self.f.release / "SHA256SUMS"
        sidecar.write_text(f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n")
        home = Path(tempfile.mkdtemp(prefix="checksum home ", dir=self.f.root))
        tools = home / "tools"
        tools.mkdir()
        curl = tools / "curl"
        barrier = '''touch "$HOME/downloading"
while [ ! -e "$HOME/resume" ]; do sleep .02; done
''' if pause == "download" else ""
        curl.write_text(f'''#!/bin/sh
set -eu
shift 9
[ "$1" = --output ] && [ "$3" = -- ]
case ${{4##*/}} in SHA256SUMS|{archive.name}) ;; *) exit 2 ;; esac
{barrier}cp -- "$REX_TEST_RELEASE/${{4##*/}}" "$2"
''')
        curl.chmod(0o700)
        if pause == "write":
            install = tools / "install"
            install.write_text(f'''#!/bin/sh
set -eu
if [ "$1" = -Dm755 ]; then
    touch "$HOME/writing"
    while [ ! -e "$HOME/resume" ]; do sleep .02; done
fi
exec {shutil.which('install')} "$@"
''')
            install.chmod(0o700)
        for tool in ("gtk-update-icon-cache", "update-desktop-database"):
            (tools / tool).symlink_to(shutil.which("true"))
        env = {**self.env, "HOME": str(home), "REX_OX_BIN": str(self.f.bin),
               "PATH": f"{tools}:/usr/bin:/bin"}
        command = ["/bin/sh", SCRIPTS / "fixtures/install-checksum-release.sh", f"v{A}"]
        return home, command, env

    def wait_for_checksum(self, process, marker):
        for _ in range(300):
            if marker.exists() or process.poll() is not None:
                break
            time.sleep(.02)
        self.assertTrue(marker.exists())

    def test_checksum_rechecks_both_roots_after_its_download(self):
        _, archive, _ = self.release(A)
        _, _, files_b = self.release(B)
        for shared in ("bin", "data"):
            with self.subTest(shared=shared):
                self.with_roots(f"shared-{shared}")
                home, command, env = self.checksum_download(archive, pause="download")
                if shared == "bin":
                    env["XDG_DATA_HOME"] = str(home / "separate data")
                else:
                    env["REX_OX_BIN"] = str(home / "separate bin")
                with subprocess.Popen(command, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                    try:
                        self.wait_for_checksum(proc, home / "downloading")
                        self.update(B)
                    finally:
                        (home / "resume").touch()
                    stdout, stderr = proc.communicate(timeout=15)
                self.assertNotEqual(proc.returncode, 0, stdout)
                self.assertIn("managed install" if shared == "bin" else "install receipt", stderr)
                self.assert_clients(B)
                self.assert_tree(files_b)

    def test_signed_writer_and_checksum_share_destination_locks(self):
        _, archive, _ = self.release(A)
        self.release(B)
        home, command, env = self.checksum_download(archive, pause="write")
        with subprocess.Popen(command, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            try:
                self.wait_for_checksum(proc, home / "writing")
                for args in (("--update", f"v{B}"), (f"v{B}",)):
                    result = self.run_cmd(*args, version=B, ok=False)
                    self.assertIn("Another install", result.stderr)
                    self.assertFalse((self.f.bin / "rex-gui").exists())
            finally:
                (home / "resume").touch()
            stdout, stderr = proc.communicate(timeout=15)
        self.assertEqual(proc.returncode, 0, stdout + stderr)
        self.assert_clients(A)

    def test_checksum_preserves_install_directory_modes(self):
        _, archive, _ = self.release(A)
        for mask in (0o002, 0o022, 0o077):
            with self.subTest(umask=oct(mask)):
                self.with_roots(f"umask-{mask}")
                self.f.bin = self.f.bin / "nested" / "bin"
                self.env["REX_OX_BIN"] = str(self.f.bin)
                existing = self.f.data
                existing.mkdir(mode=0o750)
                self.f.data = existing / "nested data"
                self.env["XDG_DATA_HOME"] = str(self.f.data)
                _, command, env = self.checksum_download(archive)
                result = subprocess.run(command, env=env, umask=mask, capture_output=True, text=True, timeout=15)
                self.assertEqual(result.returncode, 0, result.stderr)
                for path in (self.f.bin, self.f.bin.parent, self.f.bin.parent.parent, self.f.data):
                    self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o755, path)
                self.assertEqual(stat.S_IMODE(existing.stat().st_mode), 0o750)
                self.assert_clients(A)

    def test_checksum_preserves_install_directory_default_acl(self):
        setfacl = shutil.which("setfacl")
        if not setfacl:
            self.skipTest("setfacl is not available")
        _, archive, _ = self.release(A)
        self.with_roots("default-acl")
        parent = self.f.bin.parent
        parent.chmod(0o2755)
        subprocess.run([setfacl, "-dm", "u::rwx,g::---,o::---", parent], check=True)
        self.f.bin = parent / "nested" / "bin"
        self.env["REX_OX_BIN"] = str(self.f.bin)
        reference = parent / "reference"
        subprocess.run(["install", "-Dm755", "/dev/null", reference / "nested" / "bin" / "probe"],
                       check=True, umask=0o002)
        _, command, env = self.checksum_download(archive)
        result = subprocess.run(command, env=env, umask=0o002, capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        for actual, prior in ((self.f.bin, reference / "nested" / "bin"),
                              (self.f.bin.parent, reference / "nested"), (self.f.data, reference)):
            expected = stat.S_IMODE(prior.stat().st_mode)
            self.assertEqual(expected & 0o077, 0, prior)
            self.assertEqual(stat.S_IMODE(actual.stat().st_mode), expected, actual)
            for acl in ("system.posix_acl_access", "system.posix_acl_default"):
                if acl in os.listxattr(prior):
                    self.assertEqual(os.getxattr(actual, acl), os.getxattr(prior, acl), actual)
                else:
                    self.assertNotIn(acl, os.listxattr(actual), actual)
        self.assert_clients(A)

    def test_installers_refuse_write_search_only_roots(self):
        if os.geteuid() == 0:
            self.skipTest("root can open a directory without read permission")
        _, archive, _ = self.release(A)
        self.release(B)
        for denied in ("bin", "data"):
            with self.subTest(root=denied):
                self.with_roots(f"unreadable-{denied}")
                root = getattr(self.f, denied)
                root.mkdir(mode=0o300)
                self.addCleanup(root.chmod, 0o700)
                other = self.f.data if denied == "bin" else self.f.bin
                _, command, env = self.checksum_download(archive)
                results = (subprocess.run(command, env=env, capture_output=True, text=True, timeout=15),
                           self.run_cmd(f"v{B}", version=B, ok=False), self.update(B, ok=False))
                for result in results:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(f"{root}. Give the directory read permission and try again.", result.stderr)
                self.assertEqual(stat.S_IMODE(root.stat().st_mode), 0o300)
                self.assertFalse(other.exists())
                root.chmod(0o700)
                self.assertEqual(list(root.iterdir()), [])
                result = subprocess.run(command, env=env, capture_output=True, text=True, timeout=15)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assert_clients(A)

    def test_migration_refuses_a_destination_that_cannot_follow_links(self):
        _, _, files_a = self.release(A)
        self.release(B)
        self.run_cmd(f"v{A}", version=A)
        self.update(B, ok=False, step="before:stat:entry-temp:3", fault="ELOOP")
        self.assert_clients(A)
        self.assert_tree(files_a, generation=False)
        self.assertEqual(json.loads((self.f.bin / RECEIPT).read_bytes())["schema"], 1)
        for path in (*self.f.bin.iterdir(), *self.f.data.rglob("*")):
            self.assertFalse(path.is_symlink(), path)
            self.assertFalse(path.name.startswith(".rex-ox-link-"), path)
        self.assertFalse((self.store / "transaction.json").exists())
        self.assertFalse((self.store / "current").is_symlink())
        self.assertIn(f"managed user tarball. {A}\n", self.run_cmd("--status").stdout)
        self.assertIn("No interrupted update", self.run_cmd("--recover").stdout)
        self.update(B)
        self.assert_clients(B)

    def test_rollback_after_migration_does_not_follow_links_into_a_broken_target(self):
        self.release(A)
        self.release(B)
        self.run_cmd(f"v{A}", version=A)
        self.update(B, ok=False, step="after:replace:current:2", fault="kill")
        live = (self.f.bin / "rex-gui").resolve(strict=True)
        live.parent.chmod(0o700)
        live.unlink()
        self.run_cmd("--rollback")
        self.assert_clients(A)

    def test_confirm_does_not_confirm_a_release_just_recovered(self):
        self.release(A)
        self.release(B, broken=True)
        self.update(A)
        self.update(B, ok=False, step="before:replace:current:1", fault="kill")
        self.assert_clients(A)
        self.assertIn("Interrupted", self.run_cmd("--confirm").stdout)
        self.assertIn("--confirm", self.run_cmd("--status").stdout)
        self.run_cmd("--rollback")
        self.assert_clients(A)

    def test_cancelled_update_keeps_the_prepared_version_and_digest(self):
        self.release(A)
        self.release(B)
        self.release(C)
        self.update(A)
        self.update(B, ok=False, step="before:replace:current:1", fault="kill")
        self.run_cmd("--rollback")
        self.assert_clients(A)
        self.assertIn("Nothing changed", self.update(B).stdout)
        self.assertEqual(len(self.f.requests()), 2)
        self.release(B, substitute=True)
        self.assertIn("different files", self.update(B, ok=False).stderr)
        self.assertEqual(len(self.f.requests()), 2)
        self.assertIn("older", self.update(A, ok=False).stderr)
        self.update(C)
        self.run_cmd("--rollback")
        self.assert_clients(A)

    def test_recovery_finishes_an_interrupted_cancellation_without_activating(self):
        self.release(A)
        self.release(B, broken=True)
        self.update(A)
        self.update(B, ok=False, step="before:replace:current:1", fault="kill")
        cancelled = self.run_cmd("--rollback", ok=False, step="after:replace:cancelled:1", fault="kill")
        self.assertEqual(cancelled.returncode, 128 + signal.SIGKILL)
        self.run_cmd("--recover")
        self.assertEqual(self.f.requests(), [])
        self.assert_clients(A)
        self.assertIn("Nothing changed", self.update(B).stdout)

    def test_retried_confirm_and_rollback_flush_the_current_pointer(self):
        self.release(A)
        self.release(B)
        self.update(A)
        self.update(B)
        for action in ("--confirm", "--rollback"):
            with self.subTest(action=action):
                self.run_cmd(action, ok=False, step="after:replace:current:1", fault="kill")
                args = {"step": f"before:fsync:{STORE}:1", "fault": "EIO"}
                if action == "--confirm":
                    self.run_cmd("--previous-bin", **args)
                self.run_cmd(action, ok=False, **args)
                self.run_cmd(action, step="never", fault="EIO")
                self.assertIn(f"after:fsync:{STORE}:1", self.events.read_text().splitlines())

    def test_documented_backup_and_interrupted_status(self):
        docs = (SCRIPTS.parent / "docs/building.md").read_text()
        backup = docs.split("### Check install ownership", 1)[1].split("### Rehearse", 1)[0]
        self.assertRegex(backup, r"(?s)\bv1\b.*receipts.*\bv2\b.*symlinks")
        self.assertRegex(backup, r"(?s)Back up the entire `\.rex-ox-releases-v1`.*whenever it\s+exists.*regardless of receipt schema")
        status = re.split(r"\n#{1,3} ", docs.split("### Rehearse a signed tarball update", 1)[1], maxsplit=1)[0]
        self.assertIn("An update was interrupted", status)
        self.assertIn("only for local testing with signed fixtures", " ".join(status.split()))
        releasing = (SCRIPTS.parent / "docs/releasing.md").read_text()
        heading = "\n### Update an exact-tag install\n"
        self.assertIn(heading, releasing)
        update = re.split(r"\n#{1,3} ", releasing.split(heading, 1)[1], maxsplit=1)[0]
        for command in ("--update", "--confirm", "--rollback", "--previous-bin", "--recover"):
            self.assertIn(command, update)

    def test_enospc_rollback_uses_reserved_rename_and_read_only_fallback(self):
        self.release(A)
        self.release(B, broken=True)
        self.update(A)
        self.update(B)
        self.assertIn("disk is full", self.run_cmd("--rollback", ok=False, fault="ENOSPC",
                                                   step="before:replace:current:1").stderr)
        self.assertEqual(self.f.requests(), [])
        previous = Path(self.run_cmd("--previous-bin").stdout.strip())
        self.assert_clients(A, previous)
        self.run_cmd("--rollback")
        self.assert_clients(A)
        self.assertEqual(self.floor()["version"], B)

    def test_cancel_does_not_activate_a_prepared_release(self):
        _, _, files_a = self.release(A)
        self.release(B)
        self.run_cmd(f"v{A}", version=A)
        self.update(B, ok=False, step="before:replace:current:2", fault="ENOSPC")
        self.assert_clients(A)
        self.assertIn("Stopped", self.run_cmd("--rollback").stdout)
        self.assertEqual(self.f.requests(), [])
        self.assert_clients(A)
        self.assert_tree(files_a, generation=False)
        self.assertEqual(self.floor()["version"], A)

    def test_rollback_refuses_damaged_v1_before_migration_selects_a_view(self):
        journal = self.interrupt_v1_migration()
        before = journal.stat().st_ino, journal.read_bytes()
        client = self.f.bin / "rex-tui"
        client.unlink()
        result = self.run_cmd("--rollback", ok=False)
        self.assertEqual((journal.stat().st_ino, journal.read_bytes()), before)
        self.assertFalse((self.store / "cancelled").is_symlink())
        self.assertFalse((self.store / "current").is_symlink())
        self.assertIn(f"v{A}", result.stderr)
        self.assertIn("missing or changed", result.stderr)

    def test_running_v1_status_after_migration_journal_is_published(self):
        _, _, files_a = self.release(A)
        self.release(B)
        self.run_cmd(f"v{A}", version=A)
        self.update(B, ok=False, step="after:replace:transaction.json:1", fault="kill")
        exe = self.f.bin / "rex-gui"
        journal = self.store / "transaction.json"
        self.assertFalse(exe.is_symlink())
        record = journal.read_bytes()
        requests = self.f.requests()
        with patch.dict(os.environ, self.env, clear=True), \
                patch.object(install_status, "PACKAGE_TOOL_PATH", str(self.f.tools)), \
                patch.object(install_status, "PACKAGE_DATABASES", {}), \
                patch.object(install_status, "FLATPAK_INFO", self.f.root / "no-flatpak-info"), \
                patch.object(subprocess, "Popen", side_effect=AssertionError("unexpected child")), \
                patch.object(socket, "socket", side_effect=AssertionError("network I/O")), \
                exe.open("rb") as stream:
            report = install_status.inspect(stream.fileno())
        self.assertEqual((report["kind"], report["pending"], report["reason"]),
                         ("unknown", "interrupted", "interrupted_install"))
        self.assertIn("Run sh install-release.sh --status", report["guidance"])
        for field in ("identity", "running_version", "selected_version"):
            self.assertIsNone(report[field])
        self.assertEqual(report["capabilities"], {"update": False, "recover": False})
        self.assertEqual(self.f.requests(), requests)
        self.assertEqual(journal.read_bytes(), record)
        self.assert_tree(files_a, generation=False)

    def test_corrupt_migration_record_refuses_before_replacing_an_entrypoint(self):
        _, _, files_a = self.release(A)
        self.release(B)
        self.run_cmd(f"v{A}", version=A)
        self.update(B, ok=False, step="before:replace:current:1", fault="kill")
        journal = self.store / "transaction.json"
        plan = json.loads(journal.read_bytes())
        del plan["old"]["files"]["bin/rex-tui"]
        journal.chmod(0o600)
        journal.write_text(json.dumps(plan, indent=2, sort_keys=True) + "\n")
        journal.chmod(0o400)
        result = self.run_cmd("--recover", ok=False)
        self.assertIn("install files do not match", result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertEqual(self.f.requests(), [])
        self.assert_clients(A)
        self.assert_tree(files_a, generation=False)
        self.assertIsNone(self.floor())

    def interrupt_v1_migration(self):
        self.release(A)
        self.release(B)
        self.run_cmd(f"v{A}", version=A)
        result = self.update(B, ok=False, step="before:replace:current:1", fault="kill")
        self.assertEqual(result.returncode, 128 + signal.SIGKILL)
        return self.store / "transaction.json"

    def assert_recovery_refuses_before_replacing_entrypoints(self):
        def entrypoints():
            entries = []
            for name in ("rex-gui", "rex-tui"):
                path = self.f.bin / name
                info = path.lstat()
                self.assertTrue(stat.S_ISREG(info.st_mode), name)
                entries.append((info.st_dev, info.st_ino, path.read_bytes()))
            return entries

        before = entrypoints()
        result = self.run_cmd("--recover", ok=False)
        self.assertIn("install files do not match", result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertEqual(self.f.requests(), [])
        self.assertEqual(entrypoints(), before)

    def test_recovery_refuses_a_malformed_journal_old_marker(self):
        journal = self.interrupt_v1_migration()
        plan = json.loads(journal.read_bytes())
        plan["old"]["schema"] = 1.0
        journal.chmod(0o600)
        journal.write_bytes(receipt_bytes(plan))
        journal.chmod(0o400)
        # Matching root copies leave the journal's old-marker check as the only
        # reason to reject this record.
        for root in (self.f.bin, self.f.data):
            (root / RECEIPT).write_bytes(receipt_bytes(plan["old"]))
        self.assert_recovery_refuses_before_replacing_entrypoints()

    def test_recovery_refuses_a_malformed_root_copy(self):
        self.interrupt_v1_migration()
        path = self.f.data / RECEIPT
        receipt = json.loads(path.read_bytes())
        receipt["schema"] = 1.0
        path.write_bytes(receipt_bytes(receipt))
        self.assert_recovery_refuses_before_replacing_entrypoints()

    def test_killed_confirmation_and_rollback_resolve_to_one_release(self):
        _, _, files_a = self.release(A)
        _, _, files_b = self.release(B)
        for action in ("--confirm", "--rollback"):
            for when in ("before", "after"):
                with self.subTest(action=action, when=when):
                    self.with_roots(f"{action[2:]}-{when}")
                    self.update(A)
                    self.update(B)
                    self.run_cmd(action, ok=False, step=f"{when}:replace:current:1", fault="kill")
                    if action == "--rollback" and when == "after":
                        self.assert_clients(A)
                        self.assert_tree(files_a)
                    else:
                        self.assert_clients(B)
                        self.assert_tree(files_b)
                    self.assertEqual(self.floor()["version"], B)
                    self.run_cmd(action)
                    self.assertEqual(self.f.requests(), [])
                    self.assert_clients(A if action == "--rollback" else B)
                    self.assertEqual(self.floor()["version"], B)

    def test_fresh_install_recovers_without_downloading_again(self):
        _, _, files_a = self.release(A)
        self.update(A, ok=False, step="after:symlink:rex-gui:1", fault="kill")
        self.assertTrue((self.f.bin / "rex-gui").is_file())
        self.assertFalse((self.f.bin / "rex-tui").exists())
        self.run_cmd("--recover")
        self.assertEqual(self.f.requests(), [])
        self.assert_clients(A)
        self.assert_tree(files_a)

    def with_roots(self, label):
        roots = self.f.root / label
        roots.mkdir()
        self.f.bin = roots / "bin"
        self.f.data = roots / "data"
        self.env.update({"HOME": str(roots), "REX_OX_BIN": str(self.f.bin), "XDG_DATA_HOME": str(self.f.data)})

    def test_failure_before_and_after_journal(self):
        _, _, files_a = self.release(A)
        self.release(B)
        for index, (point, fault, durable) in enumerate((
            ("before:write_state:transaction:1", "ENOSPC", False),
            ("before:fsync:receipt.json:1", "EIO", False),
            ("before:replace:transaction.json:1", "EIO", False),
            ("before:replace:current:1", "ENOSPC", True),
            ("after:replace:current:1", "EIO", True),
        )):
            with self.subTest(point=point, fault=fault):
                self.with_roots(f"failure-{index}")
                custom = self.custom_icon()
                self.update(A)
                original = self.floor()
                result = self.update(B, ok=False, step=point, fault=fault)
                self.assertIn("disk is full" if fault == "ENOSPC" else "could not be read or saved", result.stderr)
                if self.floor() == original:
                    self.assert_clients(A)
                    self.assert_tree(files_a)
                else:
                    self.assert_clients(A, Path(self.run_cmd("--previous-bin").stdout.strip()))
                if durable:
                    self.run_cmd("--recover")
                    self.assertEqual(self.f.requests(), [])
                    self.assert_clients(B)
                    self.run_cmd("--rollback")
                    self.assert_clients(A)
                    self.assert_tree(files_a)
                    self.assertEqual(self.floor()["version"], B)
                else:
                    self.assertEqual(self.floor(), original)
                self.assertEqual(custom.read_bytes(), b"my icon")

    def test_killed_at_each_migration_activation_boundary(self):
        _, _, files_a = self.release(A)
        _, _, files_b = self.release(B)
        # Use a control conversion to enumerate actual link/receipt/pointer renames,
        # then cut a fresh conversion immediately before and after each change.
        self.with_roots("trace")
        self.run_cmd(f"v{A}", version=A)
        self.update(B, step="never", fault="kill")
        boundaries = [point for point in self.events.read_text().splitlines()
                      if re.match(r"(?:before|after):replace:", point)]
        self.assertEqual(len(boundaries), 36)
        for index, point in enumerate(boundaries):
            with self.subTest(point=point):
                self.with_roots(f"cut-{index}")
                self.run_cmd(f"v{A}", version=A)
                custom = self.custom_icon()
                result = self.update(B, ok=False, step=point, fault="kill")
                self.assertEqual(result.returncode, 128 + signal.SIGKILL)
                if self.floor() is None or self.floor()["version"] == A:
                    self.assert_clients(A)
                else:
                    self.assert_clients(A, Path(self.run_cmd("--previous-bin").stdout.strip()))
                if point == "before:replace:transaction.json:1":
                    self.assert_tree(files_a, generation=False)
                    continue
                self.run_cmd("--recover")
                self.assertEqual(self.f.requests(), [])
                self.assert_clients(B)
                self.assert_tree(files_b)
                self.run_cmd("--rollback")
                self.assert_clients(A)
                self.assert_tree(files_a, generation=False)
                self.assertEqual(self.floor()["version"], B)
                self.assertEqual(custom.read_bytes(), b"my icon")

    def test_split_mounts(self):
        # A caller can place this data test root on a private tmpfs (see docs/building.md).
        data_mount = os.environ.get("REX_TEST_DATA_MOUNT")
        if not data_mount:
            self.skipTest("set REX_TEST_DATA_MOUNT to a private directory on a second filesystem")
        with tempfile.TemporaryDirectory(dir=data_mount, prefix="data-test-") as directory:
            self.f.data = Path(directory)
            self.env["XDG_DATA_HOME"] = directory
            self.assertNotEqual(self.f.data.stat().st_dev, self.f.root.stat().st_dev)
            self.release(A)
            _, _, files_b = self.release(B)
            self.update(A)
            self.update(B)
            self.assert_clients(B)
            self.assert_tree(files_b)
            self.run_cmd("--rollback")
            self.assert_clients(A)

    def test_reserved_rollback_on_full_filesystem(self):
        data_mount = os.environ.get("REX_TEST_DATA_MOUNT")
        if not data_mount:
            self.skipTest("set REX_TEST_DATA_MOUNT to a private tmpfs of at most 32 MiB")
        stats = os.statvfs(data_mount)
        mount = Path(data_mount)
        fs = subprocess.check_output(["stat", "-f", "-c", "%T", mount], text=True).strip()
        if (fs != "tmpfs" or stat.S_IMODE(mount.stat().st_mode) != 0o700 or any(mount.iterdir())
                or stats.f_blocks * stats.f_frsize > 32 * 1024 * 1024):
            self.skipTest("refusing to fill anything but an empty, small private tmpfs")
        with tempfile.TemporaryDirectory(dir=data_mount, prefix="bin-test-") as directory:
            self.f.bin = Path(directory)
            self.env["REX_OX_BIN"] = directory
            self.assertNotEqual(self.f.bin.stat().st_dev, self.f.root.stat().st_dev)
            _, _, files_a = self.release(A)
            self.release(B, broken=True)
            self.update(A)
            self.update(B)
            with (self.f.bin / "disk-filler").open("wb", buffering=0) as fill:
                with self.assertRaises(OSError) as failure:
                    block = bytes(stats.f_frsize)
                    for _ in range(stats.f_blocks + 1):
                        fill.write(block)
                self.assertEqual(failure.exception.errno, errno.ENOSPC)
                self.assertEqual(os.statvfs(directory).f_bavail, 0)
                self.env["TMPDIR"] = directory
                self.assert_clients(A, Path(self.run_cmd("--previous-bin").stdout.strip()))
                self.run_cmd("--rollback")
                self.assertEqual(self.f.requests(), [])
                self.assert_clients(A)
                self.assert_tree(files_a)
                self.assertEqual(self.floor()["version"], B)


if __name__ == "__main__":
    os.environ.setdefault("TMPDIR", "/var/tmp")
    unittest.main(verbosity=2)
