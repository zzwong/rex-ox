#!/usr/bin/env python3
"""Update exact-tag installs with the production installer, offline and in private roots."""

import fcntl
import gzip
from hashlib import sha256
import hmac
import json
import os
from pathlib import Path
import runpy
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
GEN = runpy.run_path(str(SCRIPTS / "test-release-generations.py"))
SIGNED = GEN["signed"]
from recovery_release import reviewed_recovery_digests
import release_discovery_trust as discovery
import release_enrollment as enrollment
import release_install_status as install_status
from release_manifest import KINDS, encode_manifest
from release_ownership import CLIENTS
import release_verify as verify


ARCH = os.uname().machine
STORE = GEN["STORE"]
COMMIT = "c" * 40
RELEASES = "https://github.com/zzwong/rex-ox/releases/download"
LATEST = "https://api.github.com/repos/zzwong/rex-ox/releases/latest"
BASE, NEXT, LATER = "1.2.0", "1.3.0", "1.4.0"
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
if os.environ.get("REX_TEST_CRYPTOGRAPHY") == "missing":
    sys.modules["cryptography"] = None
else:
    sys.modules["release_discovery_trust"]._x509_reader = lambda: None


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
if os.environ.get("REX_TEST_AFTER_EXPIRY"):
    class _AfterExpiry:
        @staticmethod
        def now(tz):
            from datetime import datetime
            return datetime(2030, 1, 1, tzinfo=tz)

    verify.datetime = _AfterExpiry
_kill = os.environ.get("REX_TEST_KILL_AFTER")


def _kill_after(owner, name):
    original = getattr(owner, name)

    def call(*args, **kwargs):
        value = original(*args, **kwargs)
        if name == _kill:
            os.kill(os.getpid(), _signal.SIGKILL)
        return value

    setattr(owner, name, call)


if _kill:
    for _owner, _name in ((generations.Install, "seal"), (enrollment, "admit"),
                          (generations.Install, "reserve_update"), (generations.Install, "journal"),
                          (generations.Install, "switch")):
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


class ProductionUpdateTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        root = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="rex-ox-production-update-")))
        cls.clients = {}
        for version in ("1.1.0", BASE, NEXT, LATER):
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

    def app_status(self, image=None):
        """Report what About shows for the copy at image, by default the selected rex-gui."""
        image = image or (self.bin / "rex-gui").resolve()
        with patch.dict(os.environ, HOME=str(self.home)), \
                patch.object(install_status, "FLATPAK_INFO", self.root / "no-flatpak-info"), \
                patch.object(install_status.ownership, "PACKAGE_QUERIES", ()), \
                patch.object(socket, "socket", side_effect=AssertionError("network I/O")), \
                patch.object(subprocess, "Popen", side_effect=AssertionError("unexpected child")), \
                image.open("rb") as stream:
            return install_status.inspect(stream.fileno(), rescue_digest=reviewed_recovery_digests())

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
        self.assertIn("install-release.sh --confirm", app["guidance"])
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
        self.assertIn("reopen rex-gui", app["guidance"])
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
        self.assertIn(f"Confirmed Rex Ox {LATER}", self.run_installer("--confirm", PATH=str(self.offline_tools)).stdout)
        self.assert_production(self.app_status(), LATER)
        self.assert_production(self.app_status(previous / "rex-gui"), LATER, running=BASE)
        skipped = self.store / f"object-{self.admitted_object(NEXT)}/bin/rex-gui"
        self.assert_production(self.app_status(skipped), LATER, running=NEXT)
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

    def assert_legacy_refuses(self, tag):
        # The installer and the recovery script it left in the store predate
        # update admissions. Both refuse without writing, even after a rollback.
        before = self.tree()
        for command in (["/bin/sh", self.installers[tag], "--status"], [self.store / enrollment.RESCUE, "--status"]):
            result = SIGNED["run_install_command"](command, cwd=self.root, env=self.env, timeout=60)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn("enrollment evidence does not match", result.stderr)
        self.assertEqual(self.tree(), before)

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
                self.assert_clients(LATER)
                self.assertEqual(sha256(rescue.read_bytes()).hexdigest(), recovery)

    def test_missing_prerequisites_stop_before_any_request(self):
        self.install()
        self.publish(NEXT)
        before = self.tree()
        pinned = self.cosign.read_bytes()
        for label, cosign, env, expected in (
            ("missing Cosign", None, {}, "needs Cosign 3.1.6"),
            ("unpinned Cosign", b"#!/bin/sh\nexit 0\n", {}, "needs Cosign 3.1.6"),
            ("missing cryptography", pinned, {"REX_TEST_CRYPTOGRAPHY": "missing"}, "cryptography package"),
        ):
            with self.subTest(label):
                self.cosign.unlink(missing_ok=True)
                if cosign is not None:
                    self.cosign.write_bytes(cosign)
                    self.cosign.chmod(0o755)
                result = self.run_installer("--update", ok=False, **env)
                self.assertIn(expected, result.stderr)
                self.assertEqual(self.requested(), [])
                self.assertEqual(self.tree(), before)

        empty = self.root / "empty"
        empty.mkdir()
        with self.assertRaises(verify.MissingPrerequisite) as error:
            verify._check_cosign(search_path=str(empty))
        self.assertEqual(error.exception.reason, "cosign_unavailable")
        with patch.dict(sys.modules, {"cryptography": None}), self.assertRaises(verify.MissingPrerequisite) as error:
            discovery._x509_reader()
        self.assertEqual(error.exception.reason, "cryptography_unavailable")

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
                self.assertIn("install-release.sh --status", app["guidance"])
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

    def test_fixtures_match_the_release_tags(self):
        for tag in LEGACY:
            with self.subTest(tag=tag):
                result = subprocess.run(["git", "-C", SCRIPTS, "show", f"{tag}:scripts/install-release.sh"],
                                        capture_output=True)
                if result.returncode:
                    self.skipTest("the release tags are not in this checkout")
                self.assertEqual(result.stdout, legacy_installer(tag))


if __name__ == "__main__":
    os.environ.setdefault("TMPDIR", "/var/tmp")
    unittest.main(verbosity=2)
