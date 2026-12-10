#!/usr/bin/env python3
"""Update exact-tag installs with the production installer, offline and in private roots."""

import ast
from contextlib import nullcontext
import errno
import fcntl
import gzip
from hashlib import sha256
import hmac
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]
GEN = runpy.run_path(str(SCRIPTS / "test-release-generations.py"))
SIGNED = GEN["signed"]
from recovery_release import reviewed_recovery_digests
import release_discovery_trust as discovery
import release_enrollment as enrollment
import release_generations as generations
import release_install_status as install_status
from release_manifest import KINDS, encode_manifest
from release_apply_update import VERIFY_MARGIN
from release_ownership import CLIENTS
import release_verify as verify
from release_status_bundle import production_inputs, status_program
from update_feed_fixture import Response, helper_call, recorder


ARCH = os.uname().machine
STORE = GEN["STORE"]
COMMIT = "c" * 40
RELEASES = "https://github.com/zzwong/rex-ox/releases/download"
LATEST = "https://api.github.com/repos/zzwong/rex-ox/releases/latest"
BASE, NEXT, LATER, LAST = "1.2.0", "1.3.0", "1.4.0", "1.5.0"
# Byte-identical copies of scripts/install-release.sh at each tag, with the
# recovery script each one writes into a new store.
LEGACY = {
    "v1.1.0": ("6ffd29466addb255a7bb976870e0372d396ae775b8ca19e18994a1e0a0bbe521",
               "e5f22ec8ede7c10090c5fa1fd091afad24ea4d546d08316fecff9aa2b6867fb3"),
    "v1.2.0": ("d44e890adc636f0aacb9761ecab7b84cd330ef7ac153c553e3a68b14e3b46d82",
               "035193dda059b6c16328a215bda5b0c3a6147c4597577ffdf825a57da91f2183"),
}
ENTRY = '\nif __name__ == "__main__":'
# Inserted into each installer under test. The shipped installer has no
# switch for any of this. The proof suite runs the real Cosign and claim reader.
HOOKS = r'''
import hmac as _hmac
import platform as _platform
import signal as _signal
import socket as _socket


def _refuse_network(*args, **kwargs):
    raise AssertionError("network I/O")


_socket.socket = _socket.create_connection = _refuse_network
verify.SNAPSHOT_BASE = os.environ["REX_TEST_SNAPSHOT_BASE"]
verify.COSIGN_SHA256 = {_platform.machine(): os.environ["REX_TEST_COSIGN_SHA256"]}
status.PACKAGE_TOOL_PATH = os.environ["PATH"]
status.PACKAGE_DATABASES = {}
status.database_options = lambda *_: ()


def _fixture_verify(data, proof, policy, root, cosign, *, version, arch, kind="tar", scratch_parent=None):
    if policy is not None or root != ROOT or kind != "tar":
        raise AssertionError("expected the production exact-tag identity")
    if sha256(Path(cosign).read_bytes()).hexdigest() != os.environ["REX_TEST_COSIGN_SHA256"]:
        raise AssertionError("expected the private copy of the pinned Cosign")
    with open(os.environ["REX_TEST_REQUESTS"], "a") as log:
        print(f"verify {version}", file=log)
    try:
        claims = json.loads(proof)
        commit, mac = claims["commit"], bytes.fromhex(claims["mac"])
    except (ValueError, KeyError, TypeError):
        raise ValueError(verify.BUNDLE_ERROR) from None
    key = bytes.fromhex(os.environ["REX_TEST_SIGNING_KEY"])
    if not _hmac.compare_digest(mac, _hmac.new(key, data + commit.encode(), "sha256").digest()):
        raise ValueError(verify.BUNDLE_ERROR)
    return manifest.parse_manifest(data, version=version, arch=arch, commit=commit)


verify.verify_sigstore_bytes = _fixture_verify


class _Clock:
    # Inside the committed policies' lifetime unless the test asks for after it.
    @staticmethod
    def now(tz):
        from datetime import datetime
        return datetime(*((2030, 1, 1) if os.environ.get("REX_TEST_AFTER_EXPIRY") else (2026, 12, 1)), tzinfo=tz)


verify.datetime = _Clock
if "release_discovery_trust" in sys.modules:
    sys.modules["release_discovery_trust"].datetime = _Clock
_kill = os.environ.get("REX_TEST_KILL_AFTER")


def _kill_after(owner, name):
    original = getattr(owner, name)

    def call(*args, **kwargs):
        value = original(*args, **kwargs)
        if name == _kill:
            os.kill(os.getpid(), _signal.SIGKILL)
        return value

    setattr(owner, name, call)


if os.environ.get("REX_TEST_FREE_BYTES"):
    import types as _types
    generations.os.fstatvfs = lambda fd: _types.SimpleNamespace(
        f_bavail=int(os.environ["REX_TEST_FREE_BYTES"]), f_frsize=1)
if _kill:
    for _owner, _name in ((generations.Install, "seal"), (enrollment, "admit"),
                          (generations.Install, "reserve_update"), (generations.Install, "journal"),
                          (generations.Install, "switch"), (generations.Install, "keep_cancelled_floor")):
        _kill_after(_owner, _name)
'''


def legacy_installer(tag):
    data = gzip.decompress((SCRIPTS / f"fixtures/install-release-{tag}.sh.gz").read_bytes())
    if sha256(data).hexdigest() != LEGACY[tag][0]:
        raise AssertionError(f"The {tag} installer fixture changed.")
    return data


def hooked(installer):
    text = installer.decode()
    if text.count(ENTRY) != 1:
        raise AssertionError("Expected one installer entry point.")
    return text.replace(ENTRY, "\n" + HOOKS + ENTRY).encode()


class ProductionStore(unittest.TestCase):
    """Private roots, release files and synthetic signing shared by the CLI and in-app tests."""

    @classmethod
    def setUpClass(cls):
        root = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="rex-ox-production-update-")))
        cls.clients = {}
        for version in ("1.1.0", BASE, NEXT, LATER, LAST):
            executable = root / version
            subprocess.run(["cc", "-x", "c", "-", f'-DVERSION="{version}"', f'-DCOMMIT="{COMMIT}"', "-DFAIL=0",
                            "-o", executable], input=GEN["CLIENT"], text=True, check=True)
            cls.clients[version] = executable.read_bytes()
        cls.installers = {"current": root / "current.sh"}
        cls.installers["current"].write_bytes(hooked((SCRIPTS / "install-release.sh").read_bytes()))
        for tag in LEGACY:
            cls.installers[tag] = root / f"{tag}.sh"
            cls.installers[tag].write_bytes(hooked(legacy_installer(tag)))

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-production-update-test-")))
        self.home = self.root / "home"
        self.home.mkdir()
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.releases = self.root / "releases"
        self.releases.mkdir()
        self.snapshots = self.root / "snapshots"
        self.snapshots.mkdir(mode=0o700)
        self.requests = self.root / "requests"
        (self.tools / "python3").symlink_to(sys.executable)
        # Offline commands must not need curl or Cosign.
        self.offline_tools = self.root / "offline-tools"
        self.offline_tools.mkdir()
        (self.offline_tools / "python3").symlink_to(sys.executable)
        cat = shutil.which("cat")
        curl = self.tools / "curl"
        # The installer runs curl with only LC_ALL set.
        curl.write_text(f'''#!/bin/sh
set -eu
[ "$1" = --disable ]
for url; do :; done
printf '%s\\n' "$url" >> {shlex.quote(str(self.requests))}
releases={shlex.quote(str(self.releases))}
case $url in
    {LATEST}) file=$releases/latest.json ;;
    {RELEASES}/*) file=$releases/${{url#{RELEASES}/}} ;;
    *) exit 7 ;;
esac
if [ -f "$file" ]; then
    {cat} -- "$file"
    printf '200\\n' >&2
else
    printf '404\\n' >&2
fi
''')
        curl.chmod(0o755)
        self.cosign = self.tools / "cosign"
        self.cosign.write_bytes(b"#!/bin/sh\nexit 99\n")
        self.cosign.chmod(0o755)
        self.key = os.urandom(32)
        self.env = {
            "PATH": str(self.tools), "HOME": str(self.home), "TMPDIR": str(self.root),
            "REX_TEST_REQUESTS": str(self.requests),
            "REX_TEST_SNAPSHOT_BASE": str(self.snapshots), "REX_TEST_SIGNING_KEY": self.key.hex(),
            "REX_TEST_COSIGN_SHA256": sha256(self.cosign.read_bytes()).hexdigest(),
        }
        self.roots("install")

    def roots(self, label):
        self.bin = self.root / label / "bin"
        self.data = self.root / label / "data"
        self.store = self.bin / STORE
        self.env.update(REX_OX_BIN=str(self.bin), XDG_DATA_HOME=str(self.data))

    def publish(self, version, *, key=None, listed=True, tamper_archive=False):
        tag = f"v{version}"
        directory = self.releases / tag
        directory.mkdir()
        root = f"rex-ox-{version}-linux-{ARCH}"
        files = SIGNED["PAYLOAD_FIXTURE"](ARCH)
        for name in ("bin/rex-gui", "bin/rex-tui"):
            files[name] = (0o755, self.clients[version])
        archive = directory / f"{root}.tar.gz"
        GEN["write_asset"](archive, root, files)
        kinds = ("tar",) if ARCH == "aarch64" and version == "1.1.0" else KINDS[ARCH]
        digests = {kind: "d" * 64 for kind in kinds}
        digests["tar"] = sha256(archive.read_bytes()).hexdigest()
        data = encode_manifest(version=version, arch=ARCH, commit=COMMIT, digests=digests, min_glibc="2.17")
        manifest = directory / f"{root}.manifest-v1.json"
        manifest.write_bytes(data)
        mac = hmac.new(key or self.key, data + COMMIT.encode(), "sha256").hexdigest()
        manifest.with_name(manifest.name + ".sigstore.json").write_text(json.dumps({"commit": COMMIT, "mac": mac}))
        if tamper_archive:
            with archive.open("ab") as stream:
                stream.write(b"\0")
        if listed:
            names = [archive.name, manifest.name, manifest.name + ".sigstore.json"]
            (self.releases / "latest.json").write_text(json.dumps({
                "tag_name": tag, "published_at": "2026-01-01T00:00:00Z", "draft": False, "prerelease": False,
                "assets": [{"name": name, "state": "uploaded"} for name in names],
            }))
        return tag

    def run_installer(self, *args, installer="current", ok=True, **env):
        self.requests.unlink(missing_ok=True)
        result = SIGNED["run_install_command"](["/bin/sh", self.installers[installer], *args], cwd=self.root,
                                               env=self.env | env, timeout=60)
        if ok is not None:
            self.assertEqual(result.returncode == 0, ok, result.stderr or result.stdout)
        return result

    def requested(self):
        if not self.requests.exists():
            return []
        return [line.removeprefix(f"{RELEASES}/").removeprefix("https://api.github.com/repos/zzwong/rex-ox/")
                for line in self.requests.read_text().splitlines()]

    def install(self, version=BASE, installer="current"):
        tag = f"v{version}"
        if not (self.releases / tag).exists():
            self.publish(version, listed=False)
        self.assertIn(f"Installed Rex Ox {version}", self.run_installer(tag, installer=installer).stdout)
        self.assert_clients(version)

    def assert_clients(self, version, directory=None):
        directory = directory or self.bin
        for client in CLIENTS:
            result = subprocess.run([directory / client, "--version"], capture_output=True, text=True, check=True)
            self.assertEqual(result.stdout, f"{client} {version} ({COMMIT[:7]})\n")

    def tree(self):
        result = {}
        for top in (self.bin, self.data):
            for path in sorted(top.rglob("*")):
                info = path.lstat()
                content = os.readlink(path) if path.is_symlink() else path.read_bytes() if path.is_file() else None
                result[str(path)] = (info.st_mode, info.st_ino, content)
        return result

    def status(self, installer="current"):
        return self.run_installer("--status", installer=installer).stdout

    def app_status(self, image=None, *, running=None):
        """Report what About shows for the copy at image, by default the selected rex-gui.

        running is an image already open, as a process keeps its executable.
        """
        image = image or (self.bin / "rex-gui").resolve()
        with patch.dict(os.environ, HOME=str(self.home)), \
                patch.object(install_status, "FLATPAK_INFO", self.root / "no-flatpak-info"), \
                patch.object(install_status.ownership, "PACKAGE_QUERIES", ()), \
                patch.object(socket, "socket", side_effect=AssertionError("network I/O")), \
                patch.object(subprocess, "Popen", side_effect=AssertionError("unexpected child")), \
                (nullcontext(running) if running else image.open("rb")) as stream:
            return install_status.inspect(stream.fileno(), rescue_digest=reviewed_recovery_digests())

    def small_tmpfs(self):
        directory = os.environ.get("REX_TEST_DATA_MOUNT")
        if not directory:
            self.skipTest("set REX_TEST_DATA_MOUNT to an empty private tmpfs of at most 32 MiB")
        mount = Path(directory)
        stats = os.statvfs(mount)
        fs = subprocess.check_output(["stat", "-f", "-c", "%T", mount], text=True).strip()
        if (fs != "tmpfs" or stat.S_IMODE(mount.stat().st_mode) != 0o700 or any(mount.iterdir())
                or stats.f_blocks * stats.f_frsize > 32 * 1024 * 1024):
            self.skipTest("refusing to fill anything but an empty, small private tmpfs")
        return mount

    def fill(self, path, *, leave):
        """Fill the filesystem holding path until about leave bytes remain."""
        stats = os.statvfs(path.parent)
        with path.open("ab", buffering=0) as stream:
            stream.write(bytes(max(0, stats.f_bavail * stats.f_frsize - leave)))

    def objects(self):
        return {json.loads((path / ".files.json").read_bytes())["version"] for path in self.store.glob("object-*")}

    def assert_no_staging(self):
        self.assertEqual([path.name for path in self.store.iterdir()
                          if path.name.startswith(("stage-", "verify-"))], [])

    def assert_production(self, status, selected, *, running=None, pending="none", floor=None):
        self.assertEqual((status["kind"], status["reason"], status["recovery"], status["pending"]),
                         ("generation", "production_enrollment", "verified", pending), status["guidance"])
        self.assertEqual((status["running_version"], status["selected_version"]), (running or selected, selected))
        self.assertEqual(status["identity"]["effective_floor"]["version"], floor or selected)
        self.assertEqual(status["actions"], [])
        self.assertEqual(status["capabilities"], {"recover": False, "update": False})
        self.assertNotIn("original", status["guidance"])

    def admitted_object(self, version):
        (key,) = (path.name.removeprefix("admitted-").removesuffix(".json")
                  for path in self.store.glob("admitted-*.json")
                  if json.loads(path.read_bytes())["tag"] == f"v{version}")
        return key

    def floor_after_rollback(self, version):
        result = self.run_installer("--update", f"v{version}", ok=False)
        self.assertIn("rolled back or cancelled", result.stderr)
        self.assertEqual(self.requested(), [])

    def assert_legacy_refuses(self, tag):
        # The installer and the recovery script it left in the store predate
        # update admissions. Both refuse without writing, even after a rollback.
        before = self.tree()
        for command in (["/bin/sh", self.installers[tag], "--status"], [self.store / enrollment.RESCUE, "--status"]):
            result = SIGNED["run_install_command"](command, cwd=self.root, env=self.env, timeout=60)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn("enrollment evidence does not match", result.stderr)
        self.assertEqual(self.tree(), before)


class ProductionUpdateTests(ProductionStore):
    def test_update_confirm_rollback_and_previous_bin(self):
        self.install()
        self.publish(NEXT)
        result = self.run_installer("--update")
        self.assertIn(f"Installed Rex Ox {NEXT}. Rex Ox {BASE} is kept.", result.stdout)
        name = f"rex-ox-{NEXT}-linux-{ARCH}"
        self.assertEqual(self.requested(), [
            "releases/latest", f"v{NEXT}/{name}.manifest-v1.json", f"v{NEXT}/{name}.manifest-v1.json.sigstore.json",
            f"verify {NEXT}", f"v{NEXT}/{name}.tar.gz",
        ])
        self.assert_clients(NEXT)
        app = self.app_status()
        self.assert_production(app, NEXT, pending="unconfirmed")
        self.assertIn("Try both clients.", app["guidance"])
        self.assertIn("sh install-release.sh --confirm", app["guidance"])
        self.assertIn("If the earlier version is still available, you can run sh install-release.sh --rollback",
                      app["guidance"])
        status = self.status()
        self.assertIn(f"Selected release: v{NEXT}", status)
        self.assertIn(f"Updates must be newer than: v{NEXT}", status)
        self.assertIn("Run --confirm to keep it.", status)
        self.assertFalse(list(self.store.glob("stage-*")))
        self.assertEqual(len(list(self.store.glob("origin-*"))), 2)

        result = self.run_installer("--update", ok=False)
        self.assertIn("run --confirm to keep it or --rollback", result.stderr)
        self.assertEqual(self.requested(), [])

        offline = {"PATH": str(self.offline_tools)}
        previous = Path(self.run_installer("--previous-bin", **offline).stdout.strip())
        self.assertTrue(previous.is_relative_to(self.store))
        self.assert_clients(BASE, previous)
        # The first release keeps running until the user reopens it.
        app = self.app_status(previous / "rex-gui")
        self.assert_production(app, NEXT, running=BASE, pending="unconfirmed")
        self.assertIn("Restart Rex Ox to open the installed version", app["guidance"])
        self.assertIn(f"Switched back to Rex Ox {BASE}", self.run_installer("--rollback", **offline).stdout)
        self.assert_clients(BASE)
        self.assert_production(self.app_status(), BASE, floor=NEXT)
        self.assertIn(f"Updates must be newer than: v{NEXT}", self.status())
        self.floor_after_rollback(NEXT)
        result = self.run_installer("--update", ok=False)
        self.assertIn("rolled back or cancelled", result.stderr)
        self.assertEqual(self.requested(), ["releases/latest"])

        self.publish(LATER)
        self.run_installer("--update", f"v{LATER}")
        self.assert_clients(LATER)
        skipped = self.store / f"object-{self.admitted_object(NEXT)}/bin/rex-gui"
        self.assertEqual(self.objects(), {BASE, NEXT, LATER})
        with skipped.open("rb") as running:
            self.assert_production(self.app_status(running=running), LATER, running=NEXT, pending="unconfirmed")
            result = self.run_installer("--confirm", PATH=str(self.offline_tools))
            self.assertIn(f"Confirmed Rex Ox {LATER}", result.stdout)
            # Confirming deletes the release that is neither selected, the rollback target nor the first one.
            self.assertEqual(self.objects(), {BASE, LATER})
            self.assertFalse(skipped.exists())
            self.assert_no_staging()
            # A copy still running from it loses its About status until it is reopened.
            status = self.app_status(running=running)
            self.assertEqual((status["reason"], status["identity"]), ("running_image_unavailable", None))
        self.assert_production(self.app_status(), LATER)
        self.assert_production(self.app_status(previous / "rex-gui"), LATER, running=BASE)
        # Admissions and floors stay, so the deleted release is still refused below.
        self.assertTrue(self.admitted_object(NEXT))
        self.assertNotIn("--confirm", self.status())
        self.assertIn("already installed. Nothing changed.", self.run_installer("--update").stdout)
        self.assertEqual(self.requested(), ["releases/latest"])
        for version in (BASE, NEXT):
            result = self.run_installer("--update", f"v{version}", ok=False)
            self.assertIn(f"older than {LATER}", result.stderr)
            self.assertEqual(self.requested(), [])
        self.assertIn(f"Switched back to Rex Ox {BASE}", self.run_installer("--rollback").stdout)
        self.assert_clients(BASE)
        self.assert_production(self.app_status(), BASE, floor=LATER)

    def test_update_without_disk_space_changes_nothing(self):
        self.install()
        self.publish(NEXT)
        before = self.tree()
        result = self.run_installer("--update", f"v{NEXT}", ok=False, REX_TEST_FREE_BYTES="1")
        self.assertIn("Not enough disk space for the update.", result.stderr)
        self.assertIn(f"on the disk that holds {self.bin}", result.stderr)
        self.assertNotIn(f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz", self.requested())
        self.assertEqual(self.tree(), before)
        self.run_installer("--update", f"v{NEXT}")
        self.assert_clients(NEXT)

    def test_a_full_disk_is_not_a_missing_verifier(self):
        class Copy:
            def __init__(self, code):
                self.code = code

            def write(self, data):
                raise OSError(self.code, "injected write failure")

        with patch.dict(verify.COSIGN_SHA256, {ARCH: self.env["REX_TEST_COSIGN_SHA256"]}):
            with self.assertRaises(OSError) as raised:
                verify._check_cosign(Copy(errno.ENOSPC), search_path=str(self.tools))
            self.assertEqual(raised.exception.errno, errno.ENOSPC)
            with self.assertRaises(verify.MissingPrerequisite):
                verify._check_cosign(Copy(errno.EIO), search_path=str(self.tools))

    def test_legacy_enrollments_update_and_roll_back(self):
        for tag, (_, recovery) in LEGACY.items():
            with self.subTest(tag=tag):
                self.roots(tag)
                base = tag[1:]
                self.install(base, installer=tag)
                rescue = self.store / enrollment.RESCUE
                self.assertEqual(sha256(rescue.read_bytes()).hexdigest(), recovery)
                record = json.loads((self.store / enrollment.ENROLLMENT).read_bytes())
                self.assertEqual(record["discovery"], enrollment.PRODUCTION_DISCOVERY_BINDING)
                self.assertEqual(record["recovery"]["sha256"], recovery)
                self.assertIn(f"Selected release: {tag}", self.status())

                if not (self.releases / f"v{NEXT}").exists():
                    self.publish(NEXT, listed=False)
                self.run_installer("--update", f"v{NEXT}")
                self.assert_clients(NEXT)
                self.assert_production(self.app_status(), NEXT, pending="unconfirmed")
                self.assertIn(f"Selected release: v{NEXT}", self.status())
                self.assert_legacy_refuses(tag)
                self.assertIn(f"Switched back to Rex Ox {base}", self.run_installer("--rollback").stdout)
                self.assert_clients(base)
                self.assert_production(self.app_status(), base, floor=NEXT)
                self.assert_legacy_refuses(tag)
                self.floor_after_rollback(NEXT)
                if not (self.releases / f"v{LATER}").exists():
                    self.publish(LATER, listed=False)
                self.run_installer("--update", f"v{LATER}")
                self.run_installer("--confirm")
                self.assert_legacy_refuses(tag)
                self.assert_clients(LATER)
                self.assertEqual(sha256(rescue.read_bytes()).hexdigest(), recovery)

    def test_missing_prerequisites_stop_before_any_request(self):
        self.install()
        self.publish(NEXT)
        before = self.tree()
        for label, cosign in (("missing Cosign", None), ("unpinned Cosign", b"#!/bin/sh\nexit 0\n")):
            with self.subTest(label):
                self.cosign.unlink(missing_ok=True)
                if cosign is not None:
                    self.cosign.write_bytes(cosign)
                    self.cosign.chmod(0o755)
                result = self.run_installer("--update", ok=False)
                self.assertIn("needs Cosign 3.1.6", result.stderr)
                self.assertEqual(self.requested(), [])
                self.assertEqual(self.tree(), before)

        empty = self.root / "empty"
        empty.mkdir()
        with self.assertRaises(verify.MissingPrerequisite) as error:
            verify._check_cosign(search_path=str(empty))
        self.assertEqual(error.exception.reason, "cosign_unavailable")

    def test_wrong_signature_or_altered_package_changes_nothing(self):
        self.install()
        before = self.tree()
        self.publish(NEXT, key=os.urandom(32))
        result = self.run_installer("--update", ok=False)
        self.assertIn(verify.BUNDLE_ERROR, result.stderr)
        self.assertNotIn(f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz", self.requested())
        self.assertEqual(self.tree(), before)

        shutil.rmtree(self.releases / f"v{NEXT}")
        self.publish(NEXT, tamper_archive=True)
        result = self.run_installer("--update", ok=False)
        self.assertIn("does not match the signed manifest", result.stderr)
        self.assertEqual(self.tree(), before)
        self.assert_clients(BASE)

        shutil.rmtree(self.releases / f"v{NEXT}")
        self.publish(NEXT)
        (self.releases / "latest.json").write_text(json.dumps({"tag_name": f"v{NEXT}"}))
        result = self.run_installer("--update", ok=False)
        self.assertIn("listing is incomplete or invalid", result.stderr)
        self.assertEqual(self.requested(), ["releases/latest"])
        self.assertEqual(self.tree(), before)

    def test_another_install_stops_an_update_before_any_request(self):
        self.install()
        self.publish(NEXT)
        before = self.tree()
        fd = os.open(self.home, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            result = self.run_installer("--update", ok=False)
        finally:
            os.close(fd)
        self.assertIn("Another install is running", result.stderr)
        self.assertEqual(self.requested(), [])
        self.assertEqual(self.tree(), before)

    def test_killed_update_leaves_a_recoverable_install(self):
        self.publish(NEXT)
        archive = f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz"
        for step in ("seal", "admit", "reserve_update", "journal", "switch"):
            with self.subTest(step=step):
                self.roots(f"killed-{step}")
                self.install()
                result = self.run_installer("--update", ok=False, REX_TEST_KILL_AFTER=step)
                self.assertEqual(result.returncode, 128 + 9, result.stderr)
                status = self.status()
                if step in ("seal", "admit", "reserve_update"):
                    # The journal does not exist yet, so the earlier release is untouched.
                    self.assertIn(f"Selected release: v{BASE}", status)
                    self.assertIn(f"Updates must be newer than: v{BASE}", status)
                    self.assert_clients(BASE)
                    self.run_installer("--update")
                    self.assertEqual(archive in self.requested(), step == "seal")
                    self.assert_clients(NEXT)
                    continue
                self.assertIn("An update was interrupted." if step == "journal"
                              else "The new release is already selected.", status)
                self.assertIn("Run --recover to finish the update.", status)
                app = self.app_status()
                self.assertEqual((app["reason"], app["pending"], app["recovery"], app["actions"]),
                                 ("interrupted_install", "interrupted", "verified", []))
                self.assertIn("sh install-release.sh --status", app["guidance"])
                result = self.run_installer("--update", ok=False)
                self.assertIn("An update was interrupted", result.stderr)
                self.assertEqual(self.requested(), [])
                if step == "journal":
                    self.assert_clients(BASE)
                    self.assertIn("Stopped the interrupted update", self.run_installer("--rollback").stdout)
                    self.assert_clients(BASE)
                    self.floor_after_rollback(NEXT)
                else:
                    self.assert_clients(NEXT)
                    self.run_installer("--recover")
                    self.assert_clients(NEXT)
                    self.assertIn("Run --confirm to keep it.", self.status())

    def test_prepared_archive_with_different_signed_details_is_refused(self):
        self.install()
        self.publish(NEXT)
        self.run_installer("--update", ok=False, REX_TEST_KILL_AFTER="admit")
        manifest = self.releases / f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.manifest-v1.json"
        document = json.loads(manifest.read_bytes())
        digests = {asset["kind"]: asset["sha256"] for asset in document["assets"]}
        digests.update((kind, "e" * 64) for kind in digests if kind != "tar")
        if len(digests) == 1:
            self.skipTest("this architecture's manifest lists only the tarball")
        data = encode_manifest(version=NEXT, arch=ARCH, commit=COMMIT, digests=digests, min_glibc="2.17")
        manifest.write_bytes(data)
        mac = hmac.new(self.key, data + COMMIT.encode(), "sha256").hexdigest()
        manifest.with_name(manifest.name + ".sigstore.json").write_text(json.dumps({"commit": COMMIT, "mac": mac}))
        before = self.tree()
        result = self.run_installer("--update", ok=False)
        self.assertIn("different signed details", result.stderr)
        self.assertNotIn(f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz", self.requested())
        self.assertEqual(self.tree(), before)
        self.assert_clients(BASE)

    def assert_unverified(self, status):
        self.assertEqual((status["reason"], status["recovery"], status["identity"], status["actions"]),
                         ("invalid_enrollment", "unverified", None, []))
        self.assertEqual(status["capabilities"], {"recover": False, "update": False})

    def test_status_refuses_a_changed_update_snapshot(self):
        self.publish(NEXT, listed=False)
        self.publish(LATER, listed=False)
        for label in ("selected", "undo"):
            with self.subTest(label):
                self.roots(f"snapshot-{label}")
                self.install()
                self.run_installer("--update", f"v{NEXT}")
                if label == "undo":
                    # An unconfirmed update whose earlier release is itself an update.
                    self.run_installer("--confirm")
                    self.run_installer("--update", f"v{LATER}")
                self.assertEqual(self.app_status()["reason"], "production_enrollment")
                origin = self.store / enrollment.origin_directory(self.admitted_object(NEXT))
                member = origin / enrollment.ORIGIN_MANIFEST
                data = bytearray(member.read_bytes())
                data[-2] ^= 1
                origin.chmod(0o700)
                member.chmod(0o600)
                member.write_bytes(data)
                member.chmod(0o400)
                origin.chmod(0o500)
                self.assert_unverified(self.app_status())

    def test_status_refuses_a_running_copy_that_was_never_admitted(self):
        self.install()
        self.publish(NEXT)
        self.run_installer("--update", ok=False, REX_TEST_KILL_AFTER="seal")
        self.run_installer("--update")
        admitted = {path.name.removeprefix("admitted-").removesuffix(".json")
                    for path in self.store.glob("admitted-*.json")}
        (orphan,) = {path.name.removeprefix("object-") for path in self.store.glob("object-*")} - admitted
        image = self.store / f"object-{orphan}/bin/rex-gui"
        # The orphan holds the same release as the admitted copy.
        self.assertEqual(image.read_bytes(), (self.bin / "rex-gui").resolve().read_bytes())
        self.assert_production(self.app_status(), NEXT, pending="unconfirmed")
        self.assert_unverified(self.app_status(image))

    def test_rerun_restores_missing_snapshots_of_a_prepared_release(self):
        self.install()
        self.publish(NEXT)
        self.run_installer("--update", ok=False, REX_TEST_KILL_AFTER="admit")
        origin = self.store / enrollment.origin_directory(self.admitted_object(NEXT))
        saved = {path.name: path.read_bytes() for path in origin.iterdir()}
        origin.chmod(0o700)
        shutil.rmtree(origin)
        self.run_installer("--update")
        self.assertNotIn(f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz", self.requested())
        self.assertEqual({path.name: path.read_bytes() for path in origin.iterdir()}, saved)
        self.assert_clients(NEXT)
        self.assert_production(self.app_status(), NEXT, pending="unconfirmed")

    def test_rerun_refuses_a_changed_prepared_release(self):
        self.publish(NEXT)
        for label in ("client", "snapshot"):
            with self.subTest(label):
                self.roots(f"changed-{label}")
                self.install()
                self.run_installer("--update", ok=False, REX_TEST_KILL_AFTER="admit")
                key = self.admitted_object(NEXT)
                if label == "client":
                    target = self.store / f"object-{key}/bin/rex-tui"
                else:
                    target = self.store / enrollment.origin_directory(key) / enrollment.ORIGIN_MANIFEST
                target.parent.chmod(0o700)
                target.chmod(0o600)
                target.write_bytes(target.read_bytes() + b"\n")
                before = self.tree()
                result = self.run_installer("--update", ok=False)
                self.assertIn(f"The copy of Rex Ox {NEXT} that an earlier update prepared here is missing or changed",
                              result.stderr)
                self.assertIn("Wait for a newer release, or install into new roots.", result.stderr)
                self.assertNotIn(f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz", self.requested())
                self.assertEqual(self.tree(), before)
                self.assert_clients(BASE)

    def test_expired_installer_sends_no_request(self):
        self.install()
        self.publish(NEXT)
        before = self.tree()
        for args in (("--update",), ("--update", f"v{NEXT}")):
            with self.subTest(args=args):
                result = self.run_installer(*args, ok=False, REX_TEST_AFTER_EXPIRY="1")
                self.assertIn("installer from a newer release", result.stderr)
                self.assertEqual(self.requested(), [])
                self.assertEqual(self.tree(), before)


# Inserted into the production GUI helper under test, which has no switch for
# any of this. Only the Cosign check, Fulcio claim reader, package database and
# socket are stand-ins; the production policy, root and identity are real.
HELPER_HOOKS = r"""
import hmac as _hmac
import json as _json
import platform as _platform
import subprocess as _subprocess

_verify = sys.modules["release_verify"]
_trust = sys.modules["release_discovery_trust"]
_status = sys.modules["release_install_status"]
_generations = sys.modules["release_generations"]
_enrollment = sys.modules["release_enrollment"]
_fixture = _json.loads(@FIXTURE@)
_verify.SNAPSHOT_BASE = _fixture["snapshots"]
_verify.COSIGN_SHA256 = {_platform.machine(): _fixture["cosign_sha256"]}
_status.FLATPAK_INFO = _status.Path(_fixture["root"]) / "no-flatpak-info"
_status.ownership.PACKAGE_QUERIES = ()
if _fixture["noexec"]:
    import os as _os

    _statvfs = _os.statvfs

    def _noexec_scratch(path):
        info = _statvfs(path)
        if _os.fspath(path) != _fixture["snapshots"]:
            return info
        return type("statvfs", (), {"f_flag": info.f_flag | _os.ST_NOEXEC})

    _os.statvfs = _noexec_scratch


class _Clock:
    @staticmethod
    def now(tz):
        from datetime import datetime
        return datetime(*_fixture["today"], tzinfo=tz)


_verify.datetime = _trust.datetime = _Clock
_Popen = _subprocess.Popen


class _LoggedPopen(_Popen):
    def __init__(self, args, *rest, **options):
        with open(_fixture["children"], "a") as log:
            print(_json.dumps(list(map(str, args if isinstance(args, (list, tuple)) else [args]))), file=log)
        super().__init__(args, *rest, **options)


_subprocess.Popen = _LoggedPopen


def _signature(data, proof, root, cosign, *, issuer, identities, scratch_parent=None):
    if _verify.hashlib.sha256(root).hexdigest() != _verify.PRODUCTION_ROOT_SHA256:
        raise AssertionError("expected the production Sigstore root")
    if _verify.hashlib.sha256(_verify.Path(cosign).read_bytes()).hexdigest() != _fixture["cosign_sha256"]:
        raise AssertionError("expected the private copy of the pinned Cosign")
    version = _json.loads(data)["version"]
    expected = f"https://github.com/zzwong/rex-ox/.github/workflows/release-linux.yml@refs/tags/v{version}"
    if issuer != _verify.GITHUB_ACTIONS_ISSUER or identities != (expected,):
        raise ValueError(_verify.BUNDLE_ERROR)
    claims = _json.loads(proof)
    mac = _hmac.new(bytes.fromhex(_fixture["key"]), data + claims["commit"].encode(), "sha256").hexdigest()
    if not _hmac.compare_digest(mac, claims["mac"]):
        raise ValueError(_verify.BUNDLE_ERROR)


def _source_commit(leaf, repository, ref):
    if repository != "zzwong/rex-ox":
        raise ValueError(_verify.BUNDLE_ERROR)
    return _json.loads(leaf)["commit"]


_trust._blob_leaf = lambda proof: proof
_trust._verify_blob_signature = _signature
_trust._verified_source_commit = _source_commit
if _fixture["refuse_check"]:
    _offline = _enrollment.offline

    def _refuse_check(install, action, *args, **kwargs):
        if action == "--status":
            raise ValueError(_enrollment.BLOCKED)
        return _offline(install, action, *args, **kwargs)

    _enrollment.offline = _refuse_check
if _fixture["free_bytes"] is not None:
    import types as _types
    _generations.os.fstatvfs = lambda fd: _types.SimpleNamespace(f_bavail=_fixture["free_bytes"], f_frsize=1)
if _fixture["verify_margin"] is not None:
    sys.modules["release_apply_update"].VERIFY_MARGIN = _fixture["verify_margin"]
if _fixture["undeletable"]:
    import errno as _errno
    _rmdir = _generations.os.rmdir

    def _refuse_rmdir(path, *args, **kwargs):
        if str(path).startswith("stage-"):
            raise PermissionError(_errno.EACCES, "injected undeletable directory", path)
        return _rmdir(path, *args, **kwargs)

    _generations.os.rmdir = _refuse_rmdir
if _fixture["full_download"]:
    import errno as _errno
    _apply = sys.modules["release_apply_update"]

    class _Full:
        def write(self, data):
            raise OSError(_errno.ENOSPC, "injected full disk")

    _output = _apply.CancellableOutput.__init__
    _apply.CancellableOutput.__init__ = lambda self, output, *rest: _output(self, _Full(), *rest)
if _fixture["kill_after"]:
    _owner, _name = {"admit": (_enrollment, "admit"), "journal": (_generations.Install, "journal"),
                     "switch": (_generations.Install, "switch")}[_fixture["kill_after"]]
    _original = getattr(_owner, _name)

    def _kill(*args, **kwargs):
        value = _original(*args, **kwargs)
        _status.os.kill(_status.os.getpid(), _status.signal.SIGKILL)
        return value

    setattr(_owner, _name, _kill)
"""


class InAppUpdateTests(ProductionStore):
    """Update, confirm, roll back and recover with the production GUI helper and its embedded engine."""

    def setUp(self):
        super().setUp()
        self.server = self.enterContext(recorder())
        self.children = self.root / "helper-children"

    def program(self, *, today=(2026, 12, 1), kill_after=None, refuse_check=False, free_bytes=None,
                full_download=False, verify_margin=None, undeletable=False, noexec=False):
        fixture = {"snapshots": str(self.snapshots), "cosign_sha256": self.env["REX_TEST_COSIGN_SHA256"],
                   "root": str(self.root), "today": today, "children": str(self.children),
                   "key": self.key.hex(), "kill_after": kill_after, "refuse_check": refuse_check,
                   "free_bytes": free_bytes, "full_download": full_download, "verify_margin": verify_margin,
                   "undeletable": undeletable, "noexec": noexec}
        program = self.server.embed_transport(status_program(production_inputs()))
        marker = b'sys.modules["release_install_status"].embedded_main'
        hooks = HELPER_HOOKS.replace("@FIXTURE@", repr(json.dumps(fixture)))
        return program.replace(marker, hooks.encode() + marker)

    def serve(self):
        self.server.routes.clear()
        latest = self.releases / "latest.json"
        if latest.exists():
            self.server.routes[("api.github.com", "/repos/zzwong/rex-ox/releases/latest")] = Response(
                body=latest.read_bytes())
        for path in self.releases.glob("v*/*"):
            self.server.routes[("github.com", f"/zzwong/rex-ox/releases/download/{path.parent.name}/{path.name}")] = (
                Response(body=path.read_bytes()))
        self.server.drain_requests()

    def fetched(self):
        return [path.removeprefix("/repos/zzwong/rex-ox/").removeprefix("/zzwong/rex-ox/releases/download/")
                for _, path, _, _ in self.server.drain_requests()]

    def image(self, path=None):
        return self.enterContext((path or (self.bin / "rex-gui").resolve()).open("rb"))

    def call(self, image=None, *, program=None, **request):
        return helper_call(program or self.program(), image or self.image(), search_path=str(self.tools),
                           home=self.home, **request)

    def check(self, image=None, **options):
        image = image or self.image()
        status = self.call(image)
        reply = self.call(image, program=self.program(**options), expected=status["identity"])
        return status, reply

    def install_in_app(self, version, image=None):
        image = image or self.image()
        self.serve()
        status, reply = self.check(image)
        self.assertEqual((status["reason"], status["capabilities"]["update"]), ("discovery_ready", True), status)
        self.assertEqual(reply["result"]["kind"], "available", reply)
        offer = reply["result"]["offer"]
        self.assertEqual((offer["tag"], offer["policy"]["profile"]), (f"v{version}", "production"))
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        return self.call(image, apply=request)

    def select(self, action, image=None, *, expect="selected"):
        image = image or self.image()
        status = self.call(image)
        reply = self.call(image, select={"identity": status["identity"], "action": action})
        self.assertEqual(reply["kind"], expect, reply)
        return reply

    def assert_status(self, status, reason, *, running, selected, pending, actions=(), update=False):
        self.assertEqual((status["kind"], status["reason"], status["recovery"], status["pending"]),
                         ("generation", reason, "verified", pending), status["guidance"])
        self.assertEqual((status["running_version"], status["selected_version"]), (running, selected))
        self.assertEqual(status["actions"], list(actions))
        self.assertEqual(status["capabilities"], {"recover": "--recover" in actions, "update": update})

    def assert_no_store_script(self):
        # The helper uses its own engine; it never runs a recovery script kept in the store.
        commands = [json.loads(line) for line in self.children.read_text().splitlines()] if self.children.exists() else []
        self.assertFalse([command for command in commands if any(enrollment.RESCUE in arg for arg in command)])

    def test_install_confirm_and_roll_back_in_app(self):
        self.install()
        self.publish(NEXT)
        name = f"rex-ox-{NEXT}-linux-{ARCH}"
        reply = self.install_in_app(NEXT)
        self.assertEqual(reply["kind"], "installed", reply)
        self.assertEqual(self.fetched(), [
            "releases/latest", f"v{NEXT}/{name}.manifest-v1.json", f"v{NEXT}/{name}.manifest-v1.json.sigstore.json",
            f"v{NEXT}/{name}.manifest-v1.json", f"v{NEXT}/{name}.manifest-v1.json.sigstore.json",
            f"v{NEXT}/{name}.tar.gz",
        ])
        self.assert_status(reply["status"], "stale_running_generation", running=BASE, selected=NEXT,
                           pending="unconfirmed", actions=("--confirm", "--rollback"))
        self.assert_clients(NEXT)
        # The admission keeps its signed manifest and proof, so the installer reads the same records.
        admitted = json.loads((self.store / f"admitted-{self.admitted_object(NEXT)}.json").read_bytes())
        self.assertEqual((admitted["profile"], admitted["policy_sha256"]),
                         ("production", enrollment.PRODUCTION_DISCOVERY_BINDING["policy_sha256"]))
        self.assertEqual(len(list(self.store.glob("origin-*"))), 2)
        self.assertIn(f"Selected release: v{NEXT}", self.status())

        new = self.image((self.bin / "rex-gui").resolve())
        self.assert_status(self.call(new), "unconfirmed_generation", running=NEXT, selected=NEXT,
                           pending="unconfirmed", actions=("--confirm", "--rollback"))
        reply = self.select("--rollback", new)
        self.assert_status(reply["status"], "stale_running_generation", running=NEXT, selected=BASE, pending="none")
        self.assert_clients(BASE)
        old = self.image()
        self.assert_status(self.call(old), "discovery_ready", running=BASE, selected=BASE, pending="none", update=True)
        self.serve()
        self.assertEqual(self.check(old)[1]["result"]["kind"], "replay")
        self.floor_after_rollback(NEXT)

        self.publish(LATER)
        self.assertEqual(self.install_in_app(LATER, old)["kind"], "installed")
        self.assert_clients(LATER)
        later = self.image((self.bin / "rex-gui").resolve())
        # Confirm only from the release being kept, and only actions the status offers.
        self.select("--confirm", old, expect="changed")
        self.select("--recover", later, expect="changed")
        reply = self.select("--confirm", later)
        self.assert_status(reply["status"], "discovery_ready", running=LATER, selected=LATER, pending="none",
                           update=True)
        self.select("--rollback", later, expect="changed")
        self.assert_clients(LATER)
        self.assertIn(f"Selected release: v{LATER}", self.status())
        self.assertNotIn("--confirm", self.status())
        self.assert_no_store_script()

    def test_legacy_enrollments_confirm_update_and_roll_back_in_app(self):
        self.publish(NEXT, listed=False)
        for tag, (_, recovery) in LEGACY.items():
            with self.subTest(tag=tag):
                self.roots(tag)
                self.install(tag[1:], installer=tag)
                rescue = self.store / enrollment.RESCUE
                # The helper accepts the legacy enrollment as it is.
                self.assert_status(self.call(), "discovery_ready", running=tag[1:], selected=tag[1:],
                                   pending="none", update=True)
                # Only the installer can take these releases' own clients to a newer one.
                self.run_installer("--update", f"v{NEXT}")
                self.assert_legacy_refuses(tag)
                current = self.image((self.bin / "rex-gui").resolve())
                self.select("--confirm", current)
                self.assert_clients(NEXT)
                if not (self.releases / f"v{LATER}").exists():
                    self.publish(LATER)
                self.assertEqual(self.install_in_app(LATER, current)["kind"], "installed")
                later = self.image((self.bin / "rex-gui").resolve())
                self.assert_status(self.call(later), "unconfirmed_generation", running=LATER, selected=LATER,
                                   pending="unconfirmed", actions=("--confirm", "--rollback"))
                self.select("--rollback", later)
                self.assert_clients(NEXT)
                self.assertIn(f"Updates must be newer than: v{LATER}", self.status())
                self.assert_legacy_refuses(tag)
                self.assertEqual(sha256(rescue.read_bytes()).hexdigest(), recovery)
        self.assert_no_store_script()

    def test_keep_this_version_deletes_releases_it_can_no_longer_reach(self):
        self.install()
        image = self.image()
        for version in (NEXT, LATER, LAST):
            self.publish(version)
            self.assertEqual(self.install_in_app(version, image)["kind"], "installed")
            image = self.image((self.bin / "rex-gui").resolve())
            if version == LAST:
                # A stopped writer's scratch goes too, but every admission keeps its snapshots.
                scratch = [f"plan-{'1' * 32}", f".enroll-{'2' * 32}", f".origin-{'3' * 32}", f"origin-{'4' * 32}"]
                for name in scratch[:2]:
                    (self.store / name).write_bytes(b"{}")
                for name in scratch[2:]:
                    (self.store / name).mkdir(mode=0o700)
                    (self.store / name / enrollment.ORIGIN_MANIFEST).write_bytes(b"{}")
                    (self.store / name).chmod(0o500)
            reply = self.select("--confirm", image)
            self.assert_status(reply["status"], "discovery_ready", running=version, selected=version, pending="none",
                               update=True)
            self.assertLessEqual(len(self.objects()), 3)
        # The first release, the selected one and its rollback target stay.
        self.assertEqual(self.objects(), {BASE, LATER, LAST})
        self.assert_no_staging()
        kinds = [path.name.split("-")[0] for path in self.store.iterdir()]
        self.assertEqual({kind: kinds.count(kind) for kind in ("view", "ready", "admitted", "floor", "origin")},
                         {"view": 2, "ready": 1, "admitted": 4, "floor": 4, "origin": 4})
        self.assertFalse([name for name in scratch if os.path.lexists(self.store / name)])
        for path in self.store.glob("origin-*"):
            self.assertTrue((self.store / enrollment.admission_name(path.name.removeprefix("origin-"))).exists())
        self.assertIn(f"Switched back to Rex Ox {LATER}", self.run_installer("--rollback").stdout)
        self.assert_clients(LATER)
        self.floor_after_rollback(LAST)
        self.assert_no_store_script()

    def linked_home(self):
        """Reach HOME through a symlink, as /home to /var/home does, and return its real path."""
        real = self.root / "var-home" / "user"
        real.mkdir(parents=True)
        (self.root / "linked").symlink_to(real.parent)
        self.home = self.root / "linked" / "user"
        self.env["HOME"] = str(self.home)
        return real

    def test_a_symlink_above_home_does_not_stop_an_in_app_update(self):
        self.linked_home()
        self.install()
        self.publish(NEXT)
        self.assertEqual(self.install_in_app(NEXT)["kind"], "installed")
        reply = self.select("--confirm", self.image((self.bin / "rex-gui").resolve()))
        self.assert_status(reply["status"], "discovery_ready", running=NEXT, selected=NEXT, pending="none",
                           update=True)

    def test_an_update_another_installer_holds_is_busy(self):
        real = self.linked_home()
        self.install()
        self.publish(NEXT)
        self.serve()
        image = self.image()
        status, reply = self.check(image)
        self.assertEqual(reply["result"]["kind"], "available", reply)
        request = {"identity": status["identity"], "offer": reply["result"]["offer"],
                   "expires_ns": time.monotonic_ns() + 60_000_000_000}
        before = self.tree()
        # install-release.sh locks the home directory HOME resolves to, then each root.
        for locked in (real, self.bin):
            with self.subTest(locked=locked.name):
                fd = os.open(locked, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX)
                    self.assertEqual(self.call(image, apply=request), {"kind": "busy"})
                    self.assertEqual(self.call(image, select={"identity": status["identity"], "action": "--confirm"}),
                                     {"kind": "busy"})
                finally:
                    os.close(fd)
        self.assertEqual(self.tree(), before)
        fd = os.open(self.bin, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            reply = self.call(image, expected=status["identity"])
        finally:
            os.close(fd)
        self.assertEqual((reply["status"]["reason"], reply["result"]), ("install_busy", {"kind": "busy"}))
        self.assertEqual(reply["status"]["guidance"],
                         "Another update is running. Wait for it to finish, then reopen About Rex Ox.")
        self.assertEqual(self.call(image, apply=request)["kind"], "installed")

    def test_keep_this_version_succeeds_when_old_files_cannot_be_deleted(self):
        self.install()
        self.publish(NEXT)
        image = self.image()
        self.assertEqual(self.install_in_app(NEXT, image)["kind"], "installed")
        image = self.image((self.bin / "rex-gui").resolve())
        status = self.call(image)
        reply = self.call(image, program=self.program(undeletable=True),
                          select={"identity": status["identity"], "action": "--confirm"})
        self.assertEqual(reply["kind"], "selected", reply)
        self.assert_status(reply["status"], "discovery_ready", running=NEXT, selected=NEXT, pending="none",
                           update=True)
        self.assertTrue([path for path in self.store.iterdir() if path.name.startswith("stage-")])
        self.assertNotIn("Run --confirm again later", self.run_installer("--confirm").stdout)
        self.assert_no_staging()
        self.assertEqual(self.objects(), {BASE, NEXT})

    def test_in_app_install_reuses_an_admitted_release_without_room_to_download_it(self):
        self.install()
        (base,) = self.store.glob("object-*")
        selected = sum((base / name).lstat().st_size for name in json.loads((base / ".files.json").read_bytes())["files"])
        self.publish(NEXT)
        image = self.image()
        status = self.call(image)
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        with self.assertRaises(AssertionError):
            self.call(image, program=self.program(kill_after="admit"), apply=request)
        status = self.call(image)
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        archive = f"v{NEXT}/{offer['asset_name']}"
        self.fetched()
        # Without the verifier margin, the room left is enough for Cosign but not for a download.
        free = 2 * selected - 1
        self.assertGreater(free, self.cosign.stat().st_size)
        reply = self.call(image, program=self.program(free_bytes=free, verify_margin=0), apply=request)
        self.assertEqual(reply["kind"], "installed", reply)
        self.assertNotIn(archive, self.fetched())
        self.assert_clients(NEXT)

    def test_a_copy_running_from_a_release_left_in_staging_is_unavailable(self):
        self.install()
        image = (self.bin / "rex-gui").resolve()
        obj = image.parent.parent
        with image.open("rb") as running:
            # Pruning renames a release before deleting it, and a file it cannot delete keeps it there.
            obj.rename(self.store / "stage-0123456789abcdef")
            status = self.app_status(running=running)
        self.assertEqual((status["reason"], status["identity"]), ("running_image_unavailable", None))

    def test_in_app_install_checks_room_to_verify_before_any_request(self):
        # The padding makes the private Cosign copy the largest need, as with the real binary.
        self.cosign.write_bytes(self.cosign.read_bytes() + bytes(4 * 1000 * 1000))
        self.env["REX_TEST_COSIGN_SHA256"] = sha256(self.cosign.read_bytes()).hexdigest()
        cosign = self.cosign.stat().st_size
        self.install()
        (base,) = self.store.glob("object-*")
        selected = sum((base / name).lstat().st_size for name in json.loads((base / ".files.json").read_bytes())["files"])
        self.assertLess(2 * selected, cosign)
        self.publish(NEXT)
        image = self.image()
        status = self.call(image)
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        before = self.tree()
        # A negative margin cancels the Cosign share, leaving only the download estimate to refuse.
        for options in ({"free_bytes": cosign + VERIFY_MARGIN - 1},
                        {"free_bytes": 2 * selected - 1, "verify_margin": -cosign}):
            with self.subTest(**options):
                self.fetched()
                self.assertEqual(self.call(image, program=self.program(**options), apply=request),
                                 {"kind": "insufficient_space"})
                self.assertEqual(self.fetched(), [])
                self.assertEqual(self.tree(), before)
        reply = self.call(image, program=self.program(free_bytes=cosign + VERIFY_MARGIN), apply=request)
        self.assertEqual(reply["kind"], "installed", reply)
        self.assert_clients(NEXT)

    def test_full_disk_stops_an_in_app_install_before_switching(self):
        self.install()
        self.publish(NEXT)
        image = self.image()
        status = self.call(image)
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        archive = f"v{NEXT}/{offer['asset_name']}"
        before = self.tree()
        for options, downloaded in (({"free_bytes": 0}, False), ({"full_download": True}, True)):
            with self.subTest(**options):
                self.fetched()
                reply = self.call(image, program=self.program(**options), apply=request)
                self.assertEqual(reply, {"kind": "insufficient_space"})
                self.assertEqual(archive in self.fetched(), downloaded)
                self.assertEqual(self.tree(), before)
        self.assertEqual(self.call(image, apply=request)["kind"], "installed")
        self.assert_clients(NEXT)

    def test_full_small_filesystem_stops_the_install_before_switching(self):
        mount = self.small_tmpfs()
        self.bin = Path(self.enterContext(tempfile.TemporaryDirectory(dir=mount, prefix="update-bin-"))) / "bin"
        self.store = self.bin / STORE
        self.env["REX_OX_BIN"] = str(self.bin)
        self.install()
        selected = sum(path.stat().st_size for path in self.store.glob("object-*/**/*") if path.is_file())
        # Random client bytes keep the archive larger than the space the check leaves.
        self.clients = {**self.clients, NEXT: self.clients[NEXT] + os.urandom(4 * 1024 * 1024)}
        self.publish(NEXT)
        image = self.image()
        status = self.call(image)
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        archive = f"v{NEXT}/{offer['asset_name']}"
        filler = self.bin.parent / "filler"
        # The verifier margin alone is half this filesystem, so only the download estimate is checked here.
        program = self.program(verify_margin=0)
        try:
            for leave, downloaded in ((2 * selected + 512 * 1024, True), (0, False)):
                with self.subTest(leave=leave):
                    self.fill(filler, leave=leave)
                    before = self.tree()
                    self.fetched()
                    self.assertEqual(self.call(image, program=program, apply=request), {"kind": "insufficient_space"})
                    self.assertEqual(archive in self.fetched(), downloaded)
                    self.assertEqual(self.tree(), before)
            result = self.run_installer("--update", f"v{NEXT}", ok=False)
            self.assertIn("Not enough disk space for the update.", result.stderr)
        finally:
            filler.unlink()
        self.assertEqual(self.call(image, apply=request)["kind"], "installed")
        self.assert_clients(NEXT)

    def test_interrupted_in_app_install_recovers_or_rolls_back_in_app(self):
        self.publish(NEXT)
        for step, action in (("journal", "--rollback"), ("switch", "--recover"), ("journal", "--recover")):
            with self.subTest(step=step, action=action):
                self.roots(f"killed-{step}{action}")
                self.install()
                image = self.image()
                status = self.call(image)
                self.serve()
                offer = self.call(image, expected=status["identity"])["result"]["offer"]
                request = {"identity": status["identity"], "offer": offer,
                           "expires_ns": time.monotonic_ns() + 60_000_000_000}
                with self.assertRaises(AssertionError):
                    self.call(image, program=self.program(kill_after=step), apply=request)
                status = self.call(image)
                self.assert_status(status, "interrupted_install", running=BASE,
                                   selected=NEXT if step == "switch" else BASE, pending="interrupted",
                                   actions=("--recover", "--rollback"))
                reply = self.select(action, image)
                if action == "--rollback":
                    self.assert_status(reply["status"], "discovery_ready", running=BASE, selected=BASE,
                                       pending="none", update=True)
                    self.assert_clients(BASE)
                    self.floor_after_rollback(NEXT)
                else:
                    self.assert_status(reply["status"], "stale_running_generation", running=BASE, selected=NEXT,
                                       pending="unconfirmed", actions=("--confirm", "--rollback"))
                    self.assert_clients(NEXT)
                    self.assertIn("Run --confirm to keep it.", self.status())
        self.assert_no_store_script()

    def test_a_selection_settles_only_the_interrupted_update_it_was_offered_for(self):
        self.publish(NEXT)
        self.install()
        image = self.image()
        status = self.call(image)
        self.assertNotIn("plan", status["identity"])
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        with self.assertRaises(AssertionError):
            self.call(image, program=self.program(kill_after="journal"), apply=request)
        self.run_installer("--rollback", ok=False, REX_TEST_KILL_AFTER="keep_cancelled_floor")
        stale = self.call(image)
        target = json.loads((self.store / generations.PLAN).read_bytes())["target"]
        self.assertEqual((stale["interrupted"], stale["actions"]), ("cancellation", ["--recover"]))
        self.assertEqual(stale["identity"]["plan"], target)
        # Finish canceling outside this window, then start a later update that
        # stops before its switch. Only the plan tells the two states apart.
        self.run_installer("--recover")
        self.publish(LATER)
        self.run_installer("--update", ok=False, REX_TEST_KILL_AFTER="journal")
        current = self.call(image)
        self.assertEqual((current["interrupted"], current["actions"]), ("update", ["--recover", "--rollback"]))
        self.assertNotEqual(current["identity"]["plan"], target)
        self.assertEqual({**current["identity"], "plan": None}, {**stale["identity"], "plan": None})
        before = self.tree()
        reply = self.call(image, select={"identity": stale["identity"], "action": "--recover"})
        self.assertEqual(reply, {"kind": "changed"})
        self.assertEqual(self.tree(), before)
        self.assert_clients(BASE)
        reply = self.select("--rollback", image)
        self.assert_status(reply["status"], "discovery_ready", running=BASE, selected=BASE, pending="none", update=True)

    def test_rerun_after_a_stop_restores_snapshots_of_the_prepared_release(self):
        self.install()
        self.publish(NEXT)
        image = self.image()
        status = self.call(image)
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        with self.assertRaises(AssertionError):
            self.call(image, program=self.program(kill_after="admit"), apply=request)
        origin = self.store / enrollment.origin_directory(self.admitted_object(NEXT))
        saved = {path.name: path.read_bytes() for path in origin.iterdir()}
        origin.chmod(0o700)
        shutil.rmtree(origin)
        self.fetched()
        reply = self.call(image, apply=request)
        self.assertEqual(reply["kind"], "installed", reply)
        self.assertNotIn(f"v{NEXT}/{offer['asset_name']}", self.fetched())
        self.assertEqual({path.name: path.read_bytes() for path in origin.iterdir()}, saved)
        self.assert_clients(NEXT)

    def test_production_update_guidance_depends_on_the_running_build(self):
        self.install()
        manual = self.app_status()
        self.assert_production(manual, BASE)
        self.assertEqual(manual["guidance"], "This version of Rex Ox can't check for updates for your installation. "
                                             "Look for a newer version on the Rex Ox releases page on GitHub.")
        status = self.call(self.image())
        self.assert_status(status, "discovery_ready", running=BASE, selected=BASE, pending="none", update=True)
        self.assertEqual(status["guidance"], "Rex Ox can check GitHub for a newer version.")

    def test_missing_verifier_is_reported_before_any_request(self):
        self.install()
        self.publish(NEXT)
        self.serve()
        before = self.tree()
        self.cosign.rename(self.root / "cosign")
        try:
            image = self.image()
            status = self.call(image)
            reply = self.call(image, expected=status["identity"])
        finally:
            (self.root / "cosign").rename(self.cosign)
        self.assertEqual((status["reason"], status["capabilities"]["update"]), ("discovery_unavailable", False))
        self.assertIn("Cosign 3.1.6", status["guidance"])
        self.assertEqual(reply["result"]["kind"], "ineligible")
        self.assertEqual(self.fetched(), [])
        self.assertEqual(self.tree(), before)

    def test_a_noexec_scratch_directory_is_reported_before_any_request(self):
        self.install()
        self.publish(NEXT)
        self.serve()
        before = self.tree()
        image = self.image()
        status = self.call(image, program=self.program(noexec=True))
        self.assertEqual((status["reason"], status["capabilities"]["update"]), ("discovery_unavailable", False))
        self.assertEqual(status["guidance"], f"Rex Ox can't check releases because {self.snapshots} is mounted noexec. "
                                             "Allow programs to run there, then check again.")
        self.assertEqual(self.call(image)["reason"], "discovery_ready")
        self.assertEqual(self.fetched(), [])
        self.assertEqual(self.tree(), before)

    def test_expired_policy_stops_updates_but_not_offline_selection(self):
        self.install()
        self.publish(NEXT)
        image = self.image()
        status = self.call(image)
        self.serve()
        offer = self.call(image, expected=status["identity"])["result"]["offer"]
        request = {"identity": status["identity"], "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        expired = self.program(today=(2027, 6, 1))
        self.fetched()
        before = self.tree()
        status = self.call(image, program=expired)
        self.assertEqual((status["reason"], status["capabilities"]["update"]), ("discovery_unavailable", False))
        self.assertIn("too old to verify updates", status["guidance"])
        self.assertEqual(self.call(image, program=expired, apply=request), {"kind": "changed"})
        self.assertEqual(self.fetched(), [])
        self.assertEqual(self.tree(), before)

        self.assertEqual(self.install_in_app(NEXT, image)["kind"], "installed")
        self.fetched()
        status = self.call(image, program=expired)
        self.assert_status(status, "stale_running_generation", running=BASE, selected=NEXT, pending="unconfirmed",
                           actions=("--confirm", "--rollback"))
        reply = self.call(image, program=expired, select={"identity": status["identity"], "action": "--rollback"})
        self.assertEqual(reply["kind"], "selected", reply)
        self.assert_status(reply["status"], "discovery_unavailable", running=BASE, selected=BASE, pending="none")
        self.assert_clients(BASE)
        self.assertEqual(self.fetched(), [])
        self.assert_no_store_script()

    def test_a_refused_selection_that_changed_nothing_is_not_unknown(self):
        self.install()
        self.publish(NEXT)
        self.assertEqual(self.install_in_app(NEXT)["kind"], "installed")
        image = self.image((self.bin / "rex-gui").resolve())
        status = self.call(image)
        before = self.tree()
        for action in ("--confirm", "--rollback"):
            with self.subTest(action):
                reply = self.call(image, program=self.program(refuse_check=True),
                                  select={"identity": status["identity"], "action": action})
                self.assertEqual(reply, {"kind": "failed"})
                self.assertEqual(self.tree(), before)
        self.assertEqual(self.call(image), status)

    def test_wrong_signer_or_altered_package_switches_nothing(self):
        self.install()
        self.publish(NEXT, key=os.urandom(32))
        self.serve()
        image = self.image()
        status, reply = self.check(image)
        self.assertEqual(reply["result"]["kind"], "verification_failed")
        self.assertNotIn(f"v{NEXT}/rex-ox-{NEXT}-linux-{ARCH}.tar.gz", self.fetched())

        shutil.rmtree(self.releases / f"v{NEXT}")
        self.publish(NEXT, tamper_archive=True)
        before = self.tree()
        self.assertEqual(self.install_in_app(NEXT, image)["kind"], "failed")
        self.assertEqual(self.tree(), before)
        self.assert_clients(BASE)

    def test_changed_initial_policy_is_not_an_enrolled_install(self):
        self.install()
        record = json.loads((self.store / enrollment.ENROLLMENT).read_bytes())
        key = record["initial"]["object"]
        admitted = json.loads((self.store / enrollment.admission_name(key)).read_bytes())
        # Rewrite the chain of records for a production admission bound to another bootstrap policy.
        admitted["policy_sha256"] = "e" * 64
        record["bootstrap"]["sha256"] = admitted["policy_sha256"]
        record["initial"]["admission_sha256"] = enrollment.record_digest(admitted)
        floor_name, floor = enrollment.floor_binding(admitted)
        for name in (enrollment.admission_name(key), enrollment.ENROLLMENT):
            (self.store / name).unlink()
        (self.store / floor_name).unlink()
        for name, value in ((enrollment.admission_name(key), admitted), (enrollment.ENROLLMENT, record),
                            (floor_name, floor)):
            path = self.store / name
            path.write_bytes(install_status.ownership.receipt_bytes(value))
            path.chmod(0o400)
        status = self.call()
        self.assertEqual((status["reason"], status["identity"], status["actions"], status["capabilities"]),
                         ("invalid_enrollment", None, [], {"recover": False, "update": False}))


class ReleaseTagTests(unittest.TestCase):
    """Check the copies of released files against the tags, offline."""

    def setUp(self):
        missing = [tag for tag in LEGACY if subprocess.run(
            ["git", "-C", SCRIPTS, "rev-parse", "--verify", "--quiet", f"refs/tags/{tag}^{{commit}}"],
            capture_output=True).returncode]
        if not missing:
            return
        # CI fetches the tags, so a missing tag there is a broken checkout.
        if os.environ.get("GITHUB_ACTIONS") == "true":
            self.fail(f"CI must fetch the release tags {', '.join(missing)}.")
        self.skipTest(f"the release tags {', '.join(missing)} are not in this checkout; fetch them with "
                      + "git fetch --no-tags origin " + " ".join(f"refs/tags/{tag}:refs/tags/{tag}" for tag in missing))

    def tagged(self, tag, path):
        return subprocess.run(["git", "-C", SCRIPTS, "show", f"refs/tags/{tag}:{path}"],
                              capture_output=True, check=True).stdout

    def test_fixtures_match_the_release_tags(self):
        for tag in LEGACY:
            with self.subTest(tag=tag):
                self.assertEqual(self.tagged(tag, "scripts/install-release.sh"), legacy_installer(tag))

    # The GUI sends users of these stores to the installer, since their
    # recovery scripts refuse a store a newer release updated. Render each
    # script with its own tag's generator to check those digests.
    def test_gui_legacy_recovery_matches_the_release_tags(self):
        source = (SCRIPTS.parent / "crates/gui/src/updates/install.rs").read_text()
        match = re.search(r"const LEGACY_RECOVERY: \[&str; (\d+)\] = \[(.*?)\];", source, re.S)
        self.assertIsNotNone(match)
        gui = re.findall(r'"([0-9a-f]{64})"', match[2])
        self.assertEqual(len(gui), int(match[1]))
        rendered = []
        for tag, (_, recovery) in LEGACY.items():
            with self.subTest(tag=tag):
                generator = self.tagged(tag, "scripts/recovery_release.py")
                tree = ast.parse(generator)
                modules = next(ast.literal_eval(node.value) for node in tree.body if isinstance(node, ast.Assign)
                               and [target.id for target in node.targets] == ["RECOVERY_MODULES"])
                names = ["recovery_release.py", "recovery-release.in.sh", *(f"{name}.py" for name in modules)]
                with tempfile.TemporaryDirectory(prefix="rex-ox-legacy-recovery-") as temp:
                    scripts = Path(temp) / "scripts"
                    scripts.mkdir()
                    for name in names:
                        (scripts / name).write_bytes(self.tagged(tag, f"scripts/{name}"))
                    output = Path(temp) / "recovery.sh"
                    subprocess.run([sys.executable, "-I", "-B", scripts / "recovery_release.py", output],
                                   cwd=temp, check=True)
                    digest = sha256(output.read_bytes()).hexdigest()
                self.assertEqual(digest, recovery)
                rendered.append(digest)
        self.assertEqual(gui, rendered)


if __name__ == "__main__":
    os.environ.setdefault("TMPDIR", "/var/tmp")
    unittest.main(verbosity=2)
