#!/usr/bin/env python3
"""Exercise tarball enrollment and recovery without using release services."""

from concurrent.futures import ProcessPoolExecutor
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
from datetime import datetime
import errno
from hashlib import sha256
from io import StringIO
import json
import multiprocessing
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
GEN = runpy.run_path(str(SCRIPTS / "test-release-generations.py"))
SIGNED = GEN["signed"]
from recovery_release import module_sources, recovery_bytes, render, reviewed_recovery_digests
from release_discovery_trust import DiscoveryTrust, DiscoveredRelease, discovery_policy_identity
import release_enrollment as enrollment
import release_generations as generations
import release_install_status as install_status
from release_manifest import KINDS, encode_manifest
from release_ownership import DESKTOP, destinations, receipt_bytes, receipt_paths, record as write_v1_receipts
import release_payload as payload
from release_status_bundle import status_sources
from release_verify import MAX_BUNDLE_BYTES, production_policy


TAG = f"v{GEN['A']}"
ARCH = GEN["ARCH"]
STORE = GEN["STORE"]
RECEIPT = GEN["RECEIPT"]
# Exercise the installer and state transitions without a Cosign prerequisite.
# The offline proof suite separately uses the real pinned Cosign and fixture CA.
VERIFICATION_HOOK = '''
@contextmanager
def fixture_cosign():
    yield None


def fixture_verify(metadata, proof, policy, root, cosign, *, version, arch):
    signers = scratch / "fixture-signers"
    signers.write_bytes(Path(os.environ["REX_TEST_SIGNERS"]).read_bytes())
    signed = verify.verify_manifest(metadata, proof, signers, version=version, arch=arch)
    assert signed["commit"] == verify.pinned_commit(policy, f"v{version}")
    return signed


verify.pinned_cosign = fixture_cosign
verify.verify_sigstore_manifest = fixture_verify

original_verify_asset = verify.verify_asset

def verify_asset(stream, name, record):
    original_verify_asset(stream, name, record)
    if os.environ.get("REX_TEST_REPLACE_ARCHIVE"):
        replacement = scratch / "replacement"
        replacement.write_bytes(b"unverified replacement")
        replacement.replace(scratch / name)

verify.verify_asset = verify_asset
'''
ENROLLMENT_HOOKS = '''
def label(name):
    name = os.fspath(name)
    if name.startswith(("admitted-", "floor-", "object-", "view-", "stage-", "plan-", ".enroll-")):
        return name.split("-")[0]
    return name

original_event = event

def event(when, op, name):
    original_event(when, op, label(name))

def fsync_name(fd):
    path = Path(os.readlink(f'/proc/self/fd/{fd}'))
    bin_dir, data = Path(os.environ['REX_OX_BIN']), Path(os.environ['XDG_DATA_HOME'])
    store = bin_dir / generations.STORE
    if path == store:
        return 'store'
    if path.is_relative_to(store):
        first, *parts = path.relative_to(store).parts
        if first.startswith('stage-'):
            return '/'.join(('stage', *parts[1:]))
        return '/'.join((label(first), *parts))
    for name, root in (('bin', bin_dir), ('data', data)):
        if path.is_relative_to(root):
            return '/'.join((name, *(part if not part.startswith('.rex-ox-link-') else 'marker-temp'
                                    for part in path.relative_to(root).parts)))
    return path.name

original_open = os.open

def occupy(name, fd):
    with os.fdopen(original_open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=fd), 'wb') as stream:
        stream.write(b'unrelated file')


def open_file(name, flags, *args, **kwargs):
    if (os.environ.get('REX_TEST_TEMP_COLLISION') and os.fspath(name).startswith('.rex-ox-link-')
            and flags & os.O_EXCL and flags & os.O_CREAT):
        occupy(name, kwargs['dir_fd'])
    return original_open(name, flags, *args, **kwargs)

os.open = open_file
original_rename = generations.rename_noreplace

def rename_noreplace(src, dst, **kwargs):
    event('before', 'rename_noreplace', dst)
    if dst == os.environ.get('REX_TEST_RENAME_COLLISION'):
        occupy(dst, kwargs['dst_dir_fd'])
    original_rename(src, dst, **kwargs)
    event('after', 'rename_noreplace', dst)

generations.rename_noreplace = rename_noreplace
wrap('unlink', lambda path: str(path))
wrap('mkdir', lambda path, *args: Path(path).name)

original_load = load_embedded

def load_embedded(name):
    module = original_load(name)
    if name == 'release_install_status':
        module.PACKAGE_TOOL_PATH = os.environ['PATH']
        module.PACKAGE_DATABASES = {}
        module.database_options = lambda *_: ()
    return module

original_preflight = generations.preflight

def preflight(*args, **kwargs):
    Path(os.environ['REX_TEST_PREFLIGHT']).touch()
    return original_preflight(*args, **kwargs)

generations.preflight = preflight

original_scandir = os.scandir

def scandir(path):
    if (os.environ.get('REX_TEST_SCAN_FAILURE') and not isinstance(path, int)
            and Path(path).name == 'bin' and Path(path).parent.name.startswith('object-')):
        raise OSError(errno.EIO, 'injected scan failure')
    return original_scandir(path)

os.scandir = scandir
'''
# Name each pruning step the same way in every run, whatever names it picks.
PRUNE_HOOKS = '''
named_event = event

def event(when, op, name):
    name = os.fspath(name)
    named_event(when, op, "verify" if name.startswith("verify-") else name)

wrap('rmdir', lambda path: str(path))
'''


def leave_writer_scratch(store):
    """Leave what a writer stopped mid-publication would: a plan, a record, and origin snapshots."""
    names = [f"plan-{'1' * 32}", f".enroll-{'2' * 32}", f".origin-{'3' * 32}", f"origin-{'4' * 32}"]
    for name in names[:2]:
        (store / name).write_bytes(b"{}")
        (store / name).chmod(0o400)
    for name in names[2:]:
        (store / name).mkdir(mode=0o700)
        (store / name / enrollment.ORIGIN_MANIFEST).write_bytes(b"{}")
        (store / name).chmod(0o500)
    return names


class EnrollmentTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        GEN["GenerationTests"].setUpClass.__func__(cls)

    def set_up_enrollment_paths(self):
        self.f.installer_timeout = 90
        self.env = self.f.env
        self.env.update(REX_TEST_ARCH=ARCH)
        self.events = self.f.root / "events"
        self.preflight = self.f.root / "preflight"
        self.env.update(REX_TEST_EVENTS=str(self.events), REX_TEST_PREFLIGHT=str(self.preflight))
        self.roots("fresh")

    def setUp(self):
        self.f = SIGNED["SignedInstallTests"]()
        self.f.set_up_fixture(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-enrollment-test-")))
        self.set_up_enrollment_paths()
        signer_list = self.f.signers("fixture-signers", self.f.old)
        self.env["REX_TEST_SIGNERS"] = str(signer_list)
        root = self.f.root / "fixture-root.json"
        root.write_bytes(b"{}")
        self.trust = self.f.root / "policy.json"
        policy = json.loads((SCRIPTS / "fixtures/release-proof-policy.json").read_bytes())
        self.trust.write_bytes(receipt_bytes({**policy, "trusted_root_sha256": sha256(root.read_bytes()).hexdigest()}))
        self.installer = self.f.root / "enrolling.sh"
        subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", "--enroll-test-tarball",
                        "--sigstore-policy", self.trust, "--trusted-root", root, self.installer], check=True, env=self.env)
        self.injected = self.f.root / "interrupt.sh"
        self.instrument(self.installer)
        curl = self.f.tools / "curl"
        curl.write_text(curl.read_text().replace(SIGNED["RELEASES"], "https://release.example.invalid/download"))
        self.metadata, self.archive, self.files = GEN["GenerationTests"].release(self, GEN["A"])
        self.metadata.with_suffix(".json.sig").rename(self.metadata.with_suffix(".json.sigstore.json"))

    def roots(self, label, *, bin_name="custom bin"):
        self.f.bin = self.f.root / label / bin_name
        self.f.data = self.f.root / label / "desktop data"
        self.env.update(REX_OX_BIN=str(self.f.bin), XDG_DATA_HOME=str(self.f.data))
        self.store = self.f.bin / STORE
        self.rescue = self.store / enrollment.RESCUE
        self.prep = self.store / enrollment.PREPARATION
        self.record = self.store / enrollment.ENROLLMENT

    def install_unenrolled(self, *args):
        curl = self.f.tools / "curl"
        original = curl.read_text()
        curl.write_text(original.replace("https://release.example.invalid/download", SIGNED["RELEASES"]))
        self.f.sign(self.metadata)
        try:
            result = self.f.run_installer(*args, TAG)
            self.assertEqual(result.returncode, 0, result.stderr)
        finally:
            curl.write_text(original)

    def install_v1(self):
        self.install_unenrolled()

    def install(self, step="", fault="", *, migrate=False):
        self.events.unlink(missing_ok=True)
        self.env.update(REX_TEST_STEP=step, REX_TEST_FAULT=fault)
        args = ("--enroll-installed", TAG) if migrate else (TAG,)
        try:
            result = self.f.run_installer(*args, installer=self.injected)
        finally:
            self.env.update(REX_TEST_STEP="", REX_TEST_FAULT="")
        if not step:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertTrue(self.events.exists() and step in self.events.read_text().splitlines(),
                            f"Did not reach {step}: {result.stderr}")
            self.assertNotEqual(result.returncode, 0, result.stdout)
        return result

    def offline(self, *args, external=False, trace=False):
        cmd = ["/bin/sh", self.injected if trace else self.installer] if external else [self.rescue]
        # Even a verifier lookup or scratch allocation would fail in this profile.
        tools = self.f.root / "offline-tools"
        tools.mkdir(exist_ok=True)
        python = tools / "python3"
        if not python.exists():
            python.symlink_to(sys.executable)
        env = {"HOME": self.env["HOME"], "PATH": str(tools), "TMPDIR": "/dev/null"}
        if external:
            env.update(REX_OX_BIN=str(self.f.bin), XDG_DATA_HOME=str(self.f.data))
        if trace:
            self.events.unlink(missing_ok=True)
            env["REX_TEST_EVENTS"] = str(self.events)
        return SIGNED["run_install_command"]([*cmd, *args], cwd=self.f.root, env=env,
                                             timeout=self.f.installer_timeout)

    def status(self, release=None, **inputs):
        image = self.f.bin / "rex-gui"
        if not image.exists():
            images = sorted(self.store.glob("object-*/bin/rex-gui"))
            if not images:
                self.assertFalse(os.path.lexists(image))
                return None
            image = images[0]
        with patch.dict(os.environ, self.env, clear=True), \
                patch.object(install_status, "PACKAGE_TOOL_PATH", str(self.f.tools)), \
                patch.object(install_status, "PACKAGE_DATABASES", {}), \
                patch.object(install_status, "FLATPAK_INFO", self.f.root / "no-flatpak-info"), \
                patch.object(socket, "socket", side_effect=AssertionError("network I/O")), \
                patch.object(subprocess, "Popen", side_effect=AssertionError("unexpected child")), \
                image.open("rb") as stream:
            if release is not None:
                return install_status.check_discovered_release(stream.fileno(), release, **inputs)
            return install_status.inspect(stream.fileno(), **inputs)

    def discovery_inputs(self):
        root = self.f.root / "discovery-root.json"
        root.write_bytes(b"{}")
        policy = self.f.root / "discovery-policy.json"
        policy.write_bytes(receipt_bytes({
            "schema": 1, "purpose": "discovery", "profile": "test", "expires": "2039-01-01",
            "repository": "release-fixture/rex-ox", "issuer": "https://token.actions.githubusercontent.com",
            "workflow": ".github/workflows/release.yml", "ref_rule": "refs/tags/v*",
            "trusted_root_sha256": sha256(root.read_bytes()).hexdigest(),
        }))
        digest = sha256(policy.read_bytes()).hexdigest()
        return DiscoveryTrust("test", policy.read_bytes(), root.read_bytes(), digest), [
            "--discovery-policy", policy, "--discovery-trusted-root", root, "--approved-discovery-sha256", digest,
        ]

    def render_bound(self, flags, *, check=True):
        output = self.f.root / "bound.sh"
        result = subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py",
                                 "--enroll-test-tarball", "--sigstore-policy", self.trust, "--trusted-root",
                                 self.f.root / "fixture-root.json", *flags, output], env=self.env,
                                capture_output=True, text=True)
        if check:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.instrument(output)
        return result

    def instrument(self, output):
        # Exercise the writer with synthetic clients and current recovery code.
        # The signed proof suite separately qualifies the original GUI helper.
        self.installer = output
        script = output.read_text().replace('MIGRATION_RESCUE = trusted_files.get("migration-rescue")',
                                            'MIGRATION_RESCUE = RESCUE')
        output.write_text(script)
        script = script.replace("\n\nRELEASES = ", "\n" + GEN["HOOKS"] + ENROLLMENT_HOOKS
                                + VERIFICATION_HOOK + "\n\nRELEASES = ")
        self.injected.write_text(script.replace("\ntry:\n    main(sys.argv", "\nmigration_rescue = lambda *_: RESCUE\n"
                                               "\ntry:\n    main(sys.argv"))

    def add_fixture_admission(self, managed, version, policy_digest):
        manifest, archive, _ = GEN["GenerationTests"].release(self, version)
        origin = enrollment.Origin(f"v{version}", ARCH, GEN["COMMIT"], sha256(manifest.read_bytes()).hexdigest(),
                                   sha256(archive.read_bytes()).hexdigest())
        with archive.open("rb") as stream, managed.staging() as staging:
            staged = payload.stage_payload(stream, staging, version=version, arch=ARCH)
            key = managed.seal(staged, version, origin.tarball_sha256, ARCH, origin.commit)
        admitted = enrollment.admission(managed, key, origin, policy_digest)
        enrollment.publish_record(managed, enrollment.admission_name(key), admitted)
        enrollment.publish_record(managed, *enrollment.floor_binding(admitted))
        return admitted

    def fixture_status(self, trust, release=None):
        with patch("release_discovery_trust.require_discovery_prerequisites", return_value=None):
            return self.status(release, bootstrap_policy_sha256=sha256(self.trust.read_bytes()).hexdigest(),
                               discovery_trust=trust)

    def test_verified_recovery_is_not_an_action_on_an_idle_install(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        self.install()
        status = self.fixture_status(trust)
        self.assertEqual(status["recovery"], "verified")
        self.assertEqual(status["capabilities"], {"recover": False, "update": True})
        self.assertNotIn("interrupted", status)

    def test_status_reports_applicable_offline_actions_and_retains_the_floor(self):
        trust, managed = self.bound_install()
        with managed.open():
            busy = self.fixture_status(trust)
        self.assertEqual((busy["reason"], busy["pending"], busy["identity"]), ("install_busy", "busy", None))
        admitted, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        requests, before = self.f.requests(), self.f.tree()
        interrupted = self.fixture_status(trust)
        self.assertEqual(interrupted["reason"], "interrupted_install")
        self.assertEqual(interrupted["interrupted"], "update")
        self.assertEqual(interrupted["actions"], ["--recover", "--rollback"])
        self.assertEqual(interrupted["capabilities"], {"recover": True, "update": False})
        self.assertEqual(interrupted["running_version"], interrupted["selected_version"])
        self.assertEqual(self.f.requests(), requests)
        self.assertEqual(self.f.tree(), before)
        self.run_offline("--recover")
        unconfirmed = self.fixture_status(trust)
        self.assertEqual(unconfirmed["reason"], "unconfirmed_generation")
        self.assertEqual(unconfirmed["recovery"], "verified")
        self.assertEqual(unconfirmed["actions"], ["--confirm", "--rollback"])
        self.assertEqual(unconfirmed["capabilities"], {"recover": False, "update": False})
        self.run_offline("--rollback")
        status = self.fixture_status(trust)
        self.assertEqual(status["selected_version"], GEN["A"])
        self.assertEqual(status["identity"]["effective_floor"]["commit"], admitted["commit"])
        self.assertEqual(status["identity"]["effective_floor"]["archive_sha256"], admitted["tarball_sha256"])
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["B"])
        current = self.store / "current"
        replacement = self.store / "replacement"
        replacement.symlink_to(current.readlink())
        replacement.replace(current)
        changed = self.fixture_status(trust)
        self.assertEqual(changed["selected_version"], status["selected_version"])
        self.assertEqual(changed["identity"]["selected_object"], status["identity"]["selected_object"])
        self.assertNotEqual(changed["identity"]["selector"], status["identity"]["selector"])
        self.assertEqual(changed["identity"]["effective_floor"], status["identity"]["effective_floor"])

    def test_unconfirmed_status_only_offers_confirm_when_undo_payload_is_damaged(self):
        trust, managed = self.bound_install()
        previous, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--recover", "--confirm")
        self.journal_fixture_update(managed, GEN["C"], trust)
        self.run_offline("--recover")
        self.assertEqual(self.fixture_status(trust)["actions"], ["--confirm", "--rollback"])

        previous_client = self.store / f"object-{previous['object']}" / "bin/rex-tui"
        with self.subTest("package-owned"), patch.object(install_status.PackageQueries, "owner",
                                                        side_effect=lambda path: "pacman" if path == previous_client else None):
            status = self.fixture_status(trust)
            self.assertEqual(status["reason"], "mixed_ownership")
            self.assertEqual(status["actions"], [])

        with self.subTest("missing client"):
            self.remove_target_client(previous)
            requests, before = self.f.requests(), self.f.tree()
            status = self.fixture_status(trust)
            self.assertEqual(self.f.requests(), requests)
            self.assertEqual(self.f.tree(), before)
            self.assertEqual((status["reason"], status["pending"], status["recovery"]),
                             ("unconfirmed_generation", "unconfirmed", "verified"))
            self.assertEqual(status["actions"], ["--confirm"])
            self.assertEqual(status["capabilities"], {"recover": False, "update": False})
            self.assertEqual(status["guidance"], "The earlier version is missing or changed, so you can't go back. "
                                                 "Try both clients before you keep this version.")
            self.run_offline("--confirm")
            self.assertEqual(self.fixture_status(trust)["selected_version"], GEN["C"])

    def test_status_distinguishes_cancellation_from_activation(self):
        trust, managed = self.bound_install()
        admitted, target = self.journal_fixture_update(managed, GEN["B"], trust)
        self.env.update(REX_TEST_STEP="after:replace:cancelled:1", REX_TEST_FAULT="kill")
        result = self.f.run_installer("--rollback", installer=self.injected)
        self.env.update(REX_TEST_STEP="", REX_TEST_FAULT="")
        self.assertEqual(result.returncode, 128 + signal.SIGKILL, result.stderr)
        # Recovery finishes the cancellation even if the discarded payload is gone.
        self.remove_target_client(admitted)
        status = self.assert_interrupted_status(trust, ["--recover"], True)
        self.assertEqual(status["interrupted"], "cancellation")
        self.assertIn("finish canceling it and keep the earlier version", status["guidance"])
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["B"])
        self.assertEqual(status["identity"]["plan"], target)
        self.run_offline("--recover")
        settled = self.fixture_status(trust)
        self.assertEqual(settled["selected_version"], GEN["A"])
        self.assertNotIn("plan", settled["identity"])

    def test_status_only_offers_rollback_of_damaged_incoming_payload(self):
        trust, managed = self.bound_install()
        admitted, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.remove_target_client(admitted)
        status = self.assert_interrupted_status(trust, ["--rollback"], False)
        self.assertEqual(status["interrupted"], "update")
        self.assertEqual(status["guidance"], "The update files are missing or changed. You can use the earlier version.")
        self.run_offline("--rollback")
        self.assertEqual(self.fixture_status(trust)["selected_version"], GEN["A"])

    def test_status_only_offers_recovery_when_the_earlier_payload_is_missing(self):
        trust, managed = self.bound_install()
        previous, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--recover", "--confirm")
        self.journal_fixture_update(managed, GEN["C"], trust)
        self.stop_update("selected")
        self.remove_target_client(previous)
        status = self.assert_interrupted_status(trust, ["--recover"], True)
        self.assertEqual(status["interrupted"], "earlier_missing")
        self.assertEqual(status["guidance"], "The earlier version is missing or changed. You can still finish the update.")

    def remove_target_client(self, admitted):
        client = self.store / f"object-{admitted['object']}" / "bin/rex-tui"
        client.parent.chmod(0o700)
        client.unlink()
        client.parent.chmod(0o500)

    def assert_interrupted_status(self, trust, actions, recover):
        requests, before = self.f.requests(), self.f.tree()
        status = self.fixture_status(trust)
        self.assertEqual(self.f.requests(), requests)
        self.assertEqual(self.f.tree(), before)
        self.assertEqual((status["reason"], status["pending"], status["recovery"]),
                         ("interrupted_install", "interrupted", "verified"))
        self.assertEqual(status["actions"], actions)
        self.assertEqual(status["capabilities"], {"recover": recover, "update": False})
        return status

    def test_status_never_recommends_an_unverified_recovery_script(self):
        trust, _ = self.bound_install()
        record = self.record.read_bytes()
        rescue = self.rescue.read_bytes()
        for failure, reason in (("truncated", "invalid_enrollment"), ("root", "invalid_enrollment"),
                                ("abi", "unsupported_recovery"), ("missing", "rescue_unverified"),
                                ("rewritten hash", "rescue_unverified")):
            with self.subTest(failure=failure):
                document = json.loads(record)
                if failure == "root":
                    document["roots"]["bin"]["ino"] += 1
                elif failure == "abi":
                    document["recovery"]["abi"] += 1
                elif failure == "missing":
                    self.rescue.unlink()
                elif failure == "rewritten hash":
                    self.rescue.chmod(0o700)
                    self.rescue.write_bytes(b"changed")
                    self.rescue.chmod(0o500)
                    document["recovery"]["sha256"] = sha256(b"changed").hexdigest()
                self.record.chmod(0o600)
                self.record.write_bytes(b"{" if failure == "truncated" else receipt_bytes(document))
                self.record.chmod(0o400)
                status = self.fixture_status(trust)
                self.assertEqual(status["reason"], reason, status)
                self.assertEqual(status["capabilities"], {"update": False, "recover": False})
                self.assertEqual(status["recovery"], "unverified")
                self.assertEqual(status["actions"], [])
                self.assertIn("Use the installer you last used for this copy", status["guidance"])
                if failure == "missing":
                    self.rescue.write_bytes(rescue)
                    self.rescue.chmod(0o500)

    def test_discovery_is_bound_from_independent_build_input(self):
        trust, flags = self.discovery_inputs()
        bad = self.render_bound([*flags[:-1], sha256(self.trust.read_bytes()).hexdigest()], check=False)
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("Rex Ox can't verify updates for this copy", bad.stderr)
        self.render_bound(flags)
        self.install()
        record = json.loads(self.record.read_bytes())
        self.assertEqual(record["discovery"], vars(discovery_policy_identity(trust)))
        self.assertNotEqual(record["discovery"]["policy_sha256"], record["bootstrap"]["sha256"])
        self.assertTrue(self.fixture_status(trust)["capabilities"]["update"])
        self.assertFalse(self.status()["capabilities"]["update"])
        other = trust.policy.replace(b"release.yml", b"other.yml")
        wrong = replace(trust, policy=other, approved_policy_sha256=sha256(other).hexdigest())
        self.assertFalse(self.fixture_status(wrong)["capabilities"]["update"])
        self.assertFalse(self.status(discovery_trust=trust, bootstrap_policy_sha256="f" * 64)["capabilities"]["update"])
        wrong_tag = self.status(discovery_trust=trust, bootstrap_policy_sha256=record["bootstrap"]["sha256"],
                                bootstrap_tags={TAG: "f" * 40})
        self.assertEqual(wrong_tag["reason"], "discovery_not_approved")
        self.assertFalse(wrong_tag["capabilities"]["update"])
        status = self.status(discovery_trust=trust, bootstrap_policy_sha256=record["bootstrap"]["sha256"])
        self.assertFalse(status["capabilities"]["update"])
        self.assertIn("Cosign", status["guidance"])
        with patch("release_discovery_trust.datetime") as clock:
            clock.now.side_effect = lambda tz: datetime(2040, 1, 1, tzinfo=tz)
            status = self.fixture_status(trust)
        self.assertFalse(status["capabilities"]["update"])
        self.assertIn("too old to verify updates", status["guidance"])
        self.assertEqual(status["recovery"], "verified")
        self.installer.write_text(self.installer.read_text().replace(
            'def load_embedded(name):',
            'def load_embedded(name):\n    assert name != "release_discovery_trust", "offline loaded discovery"'))
        self.assertEqual(self.offline("--status").returncode, 0)
        self.assertEqual(self.offline("--confirm", external=True).returncode, 0)

    def test_null_discovery_stays_ineligible_with_approved_check_inputs(self):
        self.install()
        trust, _ = self.discovery_inputs()
        status = self.fixture_status(trust)
        self.assertEqual(status["recovery"], "verified")
        self.assertEqual(status["capabilities"], {"recover": False, "update": False})

    def test_original_installer_must_match_prepared_discovery_binding(self):
        unbound = self.installer
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        original = self.installer
        self.install("before:rename_noreplace:recovery-v1.sh:1", "kill")
        prep = self.prep.read_bytes()
        self.installer = unbound
        result = self.offline("--recover", external=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.prep.read_bytes(), prep)
        self.assertFalse(self.rescue.exists() or self.record.exists())
        self.installer = original
        self.assertEqual(self.offline("--recover", external=True).returncode, 0)
        self.assertTrue(self.fixture_status(trust)["capabilities"]["update"])

    def test_unbound_enrollment_cannot_adopt_another_admission(self):
        self.install()
        managed = generations.Install(self.f.bin, self.f.data)
        with managed.open():
            base = managed.current()
            a = managed.view(base)["object"]
            b = self.add_fixture_admission(managed, GEN["B"], sha256(self.trust.read_bytes()).hexdigest())
            target = managed.reserve_update(b["object"], {"version": GEN["B"], "digest": b["tarball_sha256"]}, ARCH, a)
            managed.journal(target, base=base)
        # Without a discovery binding, a second object cannot receive authority
        # from the bootstrap policy digest copied into its local admission.
        result = self.offline("--rollback")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.store / generations.PLAN).exists())

    def test_effective_floor_resolves_admission_after_offline_rollback_or_cancellation(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for cancelled in (False, True):
            with self.subTest(cancelled=cancelled):
                self.roots(f"floor-{cancelled}")
                self.install()
                original_enrollment = self.record.read_bytes()
                managed = generations.Install(self.f.bin, self.f.data)
                with managed.open():
                    base = managed.current()
                    a = managed.view(base)["object"]
                    b = self.add_fixture_admission(managed, GEN["B"], trust.approved_policy_sha256)
                    release = DiscoveredRelease(b["tag"], b["commit"], ARCH, b["manifest_sha256"], "unused",
                                                b["tarball_sha256"], "2.17", discovery_policy_identity(trust))
                status = self.fixture_status(trust)
                self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["A"])
                self.assertEqual(self.fixture_status(trust, release), status["identity"])
                with self.assertRaisesRegex(ValueError, "conflicting"):
                    self.fixture_status(trust, replace(release, manifest_sha256="d" * 64))
                for mismatched in (replace(release.policy, policy_sha256="c" * 64),
                                   replace(release.policy, profile="production"),
                                   replace(release.policy, policy_id="sigstore-exact-tag-v1")):
                    with self.assertRaisesRegex(ValueError, "policy"):
                        self.fixture_status(trust, replace(release, policy=mismatched))
                with managed.open():
                    floor = {"version": GEN["B"], "digest": b["tarball_sha256"]}
                    target = managed.reserve_update(b["object"], floor, ARCH, a)
                    managed.journal(target, base=base)
                self.assertFalse(self.fixture_status(trust)["capabilities"]["update"])
                if not cancelled:
                    result = self.offline("--recover")
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertFalse(self.fixture_status(trust)["capabilities"]["update"])
                    previous = self.offline("--previous-bin")
                    self.assertEqual(previous.returncode, 0, previous.stderr)
                    self.assertEqual(previous.stdout.strip(), str(self.store / f"object-{a}" / "bin"))
                    result = self.offline("--confirm")
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertTrue(self.fixture_status(trust)["capabilities"]["update"])
                if cancelled:
                    self.env.update(REX_TEST_STEP="after:replace:cancelled:1", REX_TEST_FAULT="kill")
                    result = self.f.run_installer("--rollback", installer=self.injected)
                    self.env.update(REX_TEST_STEP="", REX_TEST_FAULT="")
                    self.assertEqual(result.returncode, 128 + signal.SIGKILL, result.stderr)
                    self.assertEqual(self.fixture_status(trust)["pending"], "interrupted")
                    result = self.offline("--recover")
                else:
                    result = self.offline("--rollback")
                self.assertEqual(result.returncode, 0, result.stderr)
                status = self.fixture_status(trust)
                self.assertEqual(status["selected_version"], GEN["A"])
                self.assertTrue(status["capabilities"]["update"], status)
                self.assertEqual(self.record.read_bytes(), original_enrollment)
                effective = status["identity"]["effective_floor"]
                self.assertEqual(effective, {"version": GEN["B"], "arch": ARCH, "commit": b["commit"],
                                             "archive_sha256": b["tarball_sha256"],
                                             "manifest_sha256": b["manifest_sha256"]})
                with self.assertRaisesRegex(ValueError, "already verified"):
                    self.fixture_status(trust, release)
                for substitution in (replace(release, manifest_sha256="d" * 64),
                                     replace(release, tarball_sha256="e" * 64)):
                    with self.assertRaisesRegex(ValueError, "conflicting"):
                        self.fixture_status(trust, substitution)
                with self.assertRaisesRegex(ValueError, "older"):
                    self.fixture_status(trust, replace(release, tag=TAG))
                if cancelled:
                    # A contradictory plan must not replace a higher cancelled floor.
                    with managed.open():
                        base = managed.current()
                        initial = managed.view(base)["floor"]
                        target = managed.reserve_update(a, initial, ARCH, a)
                        managed.journal(target, base=base)
                    cancelled_selector = (self.store / generations.CANCELLED).readlink()
                    result = self.offline("--rollback")
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertEqual((self.store / generations.CANCELLED).readlink(), cancelled_selector)
                    (self.store / generations.PLAN).unlink()
                floor_name, record = enrollment.floor_binding(b)
                # Same tuple with an inconsistent admission digest must not pass.
                path = self.store / floor_name
                path.unlink()
                with managed.open():
                    enrollment.publish_record(managed, floor_name, {**record, "admission_sha256": "f" * 64})
                invalid = self.fixture_status(trust)
                self.assertFalse(invalid["capabilities"]["update"])
                self.assertEqual(invalid["reason"], "invalid_enrollment")

    def bound_install(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        self.install()
        return trust, generations.Install(self.f.bin, self.f.data)

    def journal_fixture_update(self, managed, version, trust):
        with managed.open():
            base = managed.current()
            previous = managed.view(base)["object"]
            admitted = self.add_fixture_admission(managed, version, trust.approved_policy_sha256)
            floor = {"version": version, "digest": admitted["tarball_sha256"]}
            target = managed.reserve_update(admitted["object"], floor, ARCH, previous)
            managed.journal(target, base=base)
        return admitted, target

    def run_offline(self, *actions):
        for action in actions:
            result = self.offline(action)
            self.assertEqual(result.returncode, 0, result.stderr)

    def assert_offline_selection(self, selected, floor, pending=None, *, external=False):
        before = self.referenced_state()
        result = self.offline("--status", external=external)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.referenced_state(), before)
        lines = result.stdout.splitlines()
        self.assertIn(f"Selected release: {selected['tag']}", lines)
        self.assertIn(f"Selected archive SHA-256: {selected['tarball_sha256']}", lines)
        self.assertIn(f"Updates must be newer than: {floor['tag']}", lines)
        self.assertIn(f"Archive SHA-256 at that limit: {floor['tarball_sha256']}", lines)
        if pending is None:
            self.assertFalse(any(line.startswith("Pending release:") for line in lines), lines)
        else:
            self.assertIn(f"Pending release: {pending['tag']}", lines)
            self.assertIn(f"Pending archive SHA-256: {pending['tarball_sha256']}", lines)
        return result.stdout

    def test_offline_status_distinguishes_pending_confirmed_and_rolled_back_releases(self):
        trust, managed = self.bound_install()
        initial = json.loads(self.record.read_bytes())["initial"]
        b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        prepared = self.assert_offline_selection(initial, initial, b)
        self.assertIn("Run --recover to finish", prepared)
        self.run_offline("--recover")
        unconfirmed = self.assert_offline_selection(b, b)
        self.assertIn("Open both clients", unconfirmed)
        self.run_offline("--confirm")
        confirmed = self.assert_offline_selection(b, b, external=True)
        self.assertNotIn("Open both clients", confirmed)
        self.run_offline("--rollback")
        self.assert_offline_selection(initial, b)

    def test_offline_status_reports_switch_and_cancellation_with_a_remaining_journal(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for cancelled in (False, True):
            with self.subTest(cancelled=cancelled):
                self.roots(f"pending-{cancelled}")
                self.install()
                initial = json.loads(self.record.read_bytes())["initial"]
                managed = generations.Install(self.f.bin, self.f.data)
                b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
                self.stop_update("cancelled" if cancelled else "switched")
                status = self.assert_offline_selection(initial if cancelled else b, b, b)
                self.assertIn("finish cancelling" if cancelled else "already selected", status)
                self.run_offline("--recover")
                self.assert_offline_selection(initial if cancelled else b, b)

    def stop_update(self, phase):
        pointer = "cancelled" if phase == "cancelled" else "current"
        when = "before" if phase == "prepared" else "after"
        self.env.update(REX_TEST_STEP=f"{when}:replace:{pointer}:1", REX_TEST_FAULT="kill")
        try:
            result = self.f.run_installer("--rollback" if phase == "cancelled" else "--recover",
                                          installer=self.injected)
        finally:
            self.env.update(REX_TEST_STEP="", REX_TEST_FAULT="")
        self.assertEqual(result.returncode, 128 + signal.SIGKILL, result.stderr)

    def damage_client(self, admitted, *, missing):
        path = self.store / f"object-{admitted['object']}" / "bin/rex-tui"
        if missing:
            path.parent.chmod(0o700)
            path.unlink()
            path.parent.chmod(0o500)
        else:
            path.chmod(0o700)
            path.write_bytes(b"changed fixture client")
            path.chmod(0o500)

    def test_offline_refuses_to_cancel_or_rollback_to_damaged_release(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for phase in ("prepared", "switched", "cancelled"):
            with self.subTest(phase=phase):
                self.roots(phase)
                self.install()
                a = json.loads(self.record.read_bytes())["initial"]
                managed = generations.Install(self.f.bin, self.f.data)
                b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
                self.stop_update(phase)
                self.damage_client(a, missing=phase != "cancelled")
                before = self.referenced_state()
                actions = ("--recover", "--confirm", "--rollback") if phase == "cancelled" else ("--rollback",)
                for action in actions:
                    with self.subTest(action=action):
                        result = self.offline(action)
                        self.assertNotEqual(result.returncode, 0, result.stdout)
                        self.assertEqual(self.referenced_state(), before, result.stderr)
                        self.assertIn(TAG, result.stderr)
                        self.assertIn("missing or changed", result.stderr)
                if phase != "cancelled":
                    self.run_offline("--recover")
                    self.assert_offline_selection(b, b)

    def test_offline_status_only_offers_actions_with_intact_destinations(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for phase, (actions, selected_is_b) in {
                "prepared": (("--rollback", "--recover"), False),
                "switched": (("--rollback", "--recover"), True),
                "cancelled": (("--recover", "--recover"), False),
                "unconfirmed": (("--rollback", "--confirm"), True),
        }.items():
            for damaged in ("A", "B", "both"):
                with self.subTest(phase=phase, damaged=damaged):
                    self.roots(f"{phase}-{damaged}")
                    self.install()
                    a = json.loads(self.record.read_bytes())["initial"]
                    managed = generations.Install(self.f.bin, self.f.data)
                    b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
                    if phase == "unconfirmed":
                        self.run_offline("--recover")
                    else:
                        self.stop_update(phase)
                    for label, admitted in (("A", a), ("B", b)):
                        if damaged in (label, "both"):
                            self.damage_client(admitted, missing=label == "A")
                    floor = a if phase == "prepared" else b
                    status = self.assert_offline_selection(b if selected_is_b else a, floor,
                                                           None if phase == "unconfirmed" else b)
                    if damaged in ("A", "both"):
                        self.assertIn(f"The earlier release ({a['tag']}) is missing or changed", status)
                    if damaged in ("B", "both") and phase != "cancelled":
                        self.assertIn(f"release ({b['tag']}) is missing or changed", status)
                    for action in ("--rollback", "--recover", "--confirm"):
                        offered = ((action == actions[0] and damaged == "B")
                                   or (phase != "cancelled" and action == actions[1] and damaged == "A"))
                        self.assertEqual(action in status, offered, status)
                    if phase in ("prepared", "switched") and damaged in ("B", "both"):
                        before = self.referenced_state()
                        for action in ("--recover", "--confirm"):
                            result = self.offline(action)
                            self.assertNotEqual(result.returncode, 0, result.stdout)
                            self.assertIn(f"Release {b['tag']} is missing or changed", result.stderr)
                            self.assertEqual(self.referenced_state(), before)

    def test_offline_status_reports_first_enrollment_selection(self):
        for stop, selected in (("before:rename_noreplace:current:1", False),
                               ("after:unlink:transaction.json:1", True),
                               ("after:rename_noreplace:enrollment-v1.json:1", True)):
            self.roots(stop.replace(":", "-"))
            self.install(stop, "kill")
            prep = json.loads(self.prep.read_bytes())["admission"]
            before = self.referenced_state()
            for external in (False, True):
                with self.subTest(stop=stop, external=external):
                    if selected:
                        output = self.assert_offline_selection(prep, prep, external=external)
                    else:
                        result = self.offline("--status", external=external)
                        self.assertEqual(result.returncode, 0, result.stderr)
                        output = result.stdout
                        self.assertIn("No release is selected.", output)
                        self.assertIn(f"Prepared release: {TAG}", output)
                        self.assertIn(f"Prepared archive SHA-256: {prep['tarball_sha256']}", output)
                        self.assertNotIn("Selected release:", output)
                    self.assertIn("Enrollment was interrupted", output)
                    self.assertIn("--recover", output)
                    self.assertEqual(self.referenced_state(), before)

    def test_offline_first_enrollment_does_not_offer_recovery_of_damaged_payload(self):
        self.install("before:rename_noreplace:current:1", "kill")
        admitted = json.loads(self.prep.read_bytes())["admission"]
        self.damage_client(admitted, missing=True)
        before = self.referenced_state()
        result = self.offline("--status")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"The prepared release ({TAG}) is missing or changed", result.stdout)
        self.assertNotIn("--recover", result.stdout)
        result = self.offline("--recover")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"Release {TAG} is missing or changed", result.stderr)
        self.assertEqual(self.referenced_state(), before)

    def test_offline_rollback_and_previous_bin_ignore_damaged_historical_payload(self):
        trust, managed = self.bound_install()
        initial = json.loads(self.record.read_bytes())["initial"]
        b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--recover", "--confirm")
        c, _ = self.journal_fixture_update(managed, GEN["C"], trust)
        self.run_offline("--recover", "--confirm")
        a_dir = self.store / f"object-{initial['object']}"
        (a_dir / "bin").chmod(0o700)
        (a_dir / "bin/rex-gui").unlink()

        b_dir = self.store / f"object-{b['object']}" / "bin"
        before = self.referenced_state()
        previous = self.offline("--previous-bin")
        self.assertEqual(previous.returncode, 0, previous.stderr)
        self.assertEqual(previous.stdout.strip(), str(b_dir))
        self.assertEqual(self.referenced_state(), before)
        GEN["GenerationTests"].assert_clients(self, GEN["B"], b_dir)

        def assert_recovery_refuses():
            for action in ("--previous-bin", "--rollback"):
                result = self.offline(action)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertEqual(result.stdout, "")
                self.assertEqual(self.referenced_state(), before)

        # Ignoring historical payload damage must not weaken the bootstrap
        # file index check or the payload check for the actual destination.
        index = a_dir / ".files.json"
        original = index.read_bytes()
        changed = json.loads(original)
        changed["files"]["bin/rex-gui"] = "a" * 64
        index.chmod(0o600)
        index.write_bytes(receipt_bytes(changed))
        index.chmod(0o400)
        assert_recovery_refuses()
        index.chmod(0o600)
        index.write_bytes(original)
        index.chmod(0o400)

        client = b_dir / "rex-tui"
        original = client.read_bytes()
        client.chmod(0o700)
        client.write_bytes(b"damaged")
        client.chmod(0o500)
        assert_recovery_refuses()
        client.chmod(0o700)
        client.write_bytes(original)
        client.chmod(0o500)
        self.run_offline("--rollback")
        GEN["GenerationTests"].assert_clients(self, GEN["B"])
        self.assert_offline_selection(b, c)

    def referenced_state(self):
        state = []
        paths = [self.store / name for name in ("current", generations.PLAN, generations.CANCELLED,
                                                enrollment.PREPARATION, enrollment.ENROLLMENT)]
        for path in [*paths, *sorted(self.store.glob("ready-*"))]:
            if not os.path.lexists(path):
                state.append(None)
            else:
                state.append((path.lstat().st_ino, path.readlink() if path.is_symlink() else path.read_bytes()))
        return state

    def assert_refuses_referenced_state(self, trust):
        before = self.referenced_state()
        for action in ("--status", "--recover", "--rollback", "--confirm", "--previous-bin"):
            with self.subTest(action=action):
                result = self.offline(action)
                self.assertEqual(self.referenced_state(), before, result.stdout)
                self.assertNotEqual(result.returncode, 0, result.stdout)
        status = self.fixture_status(trust)
        self.assertEqual(self.referenced_state(), before)
        self.assertEqual(status["reason"], "invalid_enrollment", status)
        self.assertEqual(status["capabilities"], {"recover": False, "update": False}, status)
        release = DiscoveredRelease(f"v{GEN['C']}", GEN["COMMIT"], ARCH, "a" * 64, "unused", "b" * 64,
                                    "2.17", discovery_policy_identity(trust))
        with self.assertRaisesRegex(install_status.DiscoveryRefusal, "couldn't check how this copy was installed"):
            self.fixture_status(trust, release)
        self.assertEqual(self.referenced_state(), before)

    def test_cancelled_pointer_must_name_a_moved_activation(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for role in ("undo", "confirm", "reserved activation"):
            with self.subTest(role=role):
                self.roots(role)
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                with managed.open():
                    a = managed.view(managed.current())["object"]
                    b = self.add_fixture_admission(managed, GEN["B"], trust.approved_policy_sha256)
                    target = managed.reserve_update(b["object"], {"version": GEN["B"], "digest": b["tarball_sha256"]},
                                                    ARCH, a)
                    key = managed.view(target).get(role, target)
                    if role != "reserved activation":
                        (self.store / f"ready-{key}").rename(self.store / generations.CANCELLED)
                    else:
                        (self.store / generations.CANCELLED).symlink_to(f"view-{key}")
                self.assert_refuses_referenced_state(trust)

    def test_unconfirmed_journal_base_cannot_be_lost(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for switched in (False, True):
            with self.subTest(switched=switched):
                self.roots(f"journal-base-{switched}")
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                self.journal_fixture_update(managed, GEN["B"], trust)
                self.run_offline("--recover")
                self.assertEqual(self.fixture_status(trust)["reason"], "unconfirmed_generation")
                _, target = self.journal_fixture_update(managed, GEN["C"], trust)
                if switched:
                    with managed.open():
                        managed.switch(target)
                self.assert_refuses_referenced_state(trust)

    def test_newer_cancellation_cannot_coexist_with_unconfirmed_selection(self):
        trust, managed = self.bound_install()
        self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--recover")
        _, target = self.journal_fixture_update(managed, GEN["C"], trust)
        (self.store / f"ready-{target}").rename(self.store / generations.CANCELLED)
        (self.store / generations.PLAN).unlink()
        self.assert_refuses_referenced_state(trust)

    def test_newer_cancellation_must_match_settled_base(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for phase in ("idle", "journaled", "switched"):
            with self.subTest(phase=phase):
                self.roots(phase)
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                with managed.open():
                    a = managed.view(managed.current())["object"]
                self.journal_fixture_update(managed, GEN["B"], trust)
                self.run_offline("--recover", "--confirm")
                status = self.fixture_status(trust)
                self.assertEqual(status["reason"], "fixture_discovery_ready", status)
                self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["B"])
                # Confirmation deletes reservations nothing names, so reserve C after it.
                with managed.open():
                    c = self.add_fixture_admission(managed, GEN["C"], trust.approved_policy_sha256)
                    floor = {"version": GEN["C"], "digest": c["tarball_sha256"]}
                    unused = managed.reserve_update(c["object"], floor, ARCH, a)
                if phase != "idle":
                    _, target = self.journal_fixture_update(managed, GEN["D"], trust)
                    if phase == "switched":
                        with managed.open():
                            managed.switch(target)
                (self.store / f"ready-{unused}").rename(self.store / generations.CANCELLED)
                self.assert_refuses_referenced_state(trust)

    def test_cancellation_from_confirmed_selection_survives_its_rollback(self):
        trust, managed = self.bound_install()
        self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--recover", "--confirm")
        _, cancelled = self.journal_fixture_update(managed, GEN["C"], trust)
        # The first rollback cancels C. The second rolls B back to A.
        for selected in (GEN["B"], GEN["A"]):
            self.run_offline("--rollback", "--status")
            status = self.fixture_status(trust)
            self.assertEqual(status["reason"], "fixture_discovery_ready", status)
            self.assertEqual(status["selected_version"], selected, status)
            self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["C"], status)
            self.assertEqual((self.store / generations.CANCELLED).readlink(), Path(f"view-{cancelled}"))

        # C is still newer than the journal base's floor, even after D switches.
        _, target = self.journal_fixture_update(managed, GEN["D"], trust)
        self.run_offline("--status")
        self.assertEqual(self.fixture_status(trust)["reason"], "interrupted_install")
        with managed.open():
            managed.switch(target)
        self.run_offline("--status")
        self.assertEqual(self.fixture_status(trust)["reason"], "interrupted_install")
        self.run_offline("--recover", "--confirm")
        status = self.fixture_status(trust)
        self.assertEqual(status["reason"], "fixture_discovery_ready", status)
        self.assertEqual(status["selected_version"], GEN["D"], status)
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["D"], status)

    def test_plan_cannot_replay_or_replace_a_cancelled_floor(self):
        trust, managed = self.bound_install()
        b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--rollback")
        c, cancelled = self.journal_fixture_update(managed, GEN["C"], trust)
        self.run_offline("--rollback", "--status")
        self.assertEqual((self.store / generations.CANCELLED).readlink(), Path(f"view-{cancelled}"))
        self.assertEqual(self.fixture_status(trust)["identity"]["effective_floor"]["version"], GEN["C"])
        with managed.open():
            base = managed.current()
            a = managed.view(base)["object"]
        for admitted in (b, c):
            with self.subTest(version=admitted["tag"]):
                with managed.open():
                    floor = {"version": admitted["tag"][1:], "digest": admitted["tarball_sha256"]}
                    target = managed.reserve_update(admitted["object"], floor, ARCH, a)
                    managed.journal(target, base=base)
                self.assert_refuses_referenced_state(trust)
                with managed.open():
                    managed.switch(target)
                self.assert_refuses_referenced_state(trust)
                # Remove the contradictory plan and restore the synthetic base for the next probe.
                (self.store / generations.PLAN).unlink()
                current = self.store / "current"
                current.unlink()
                current.symlink_to(f"view-{base}")

    def test_missing_admission_for_previous_selection(self):
        trust, managed = self.bound_install()
        b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--recover", "--confirm")
        self.journal_fixture_update(managed, GEN["C"], trust)
        self.run_offline("--recover", "--confirm")
        status = self.fixture_status(trust)
        self.assertEqual(status["recovery"], "verified")
        self.assertEqual(status["capabilities"], {"recover": False, "update": True}, status)
        with managed.open():
            undo = managed.view(managed.current())["undo"]
        admission = self.store / enrollment.admission_name(b["object"])
        for owned in (self.f.data / GEN["install_status"].ownership.ICONS[0],
                      admission, self.store / enrollment.floor_binding(b)[0],
                      self.store / f"object-{b['object']}" / ".files.json",
                      self.store / f"view-{undo}" / "receipt.json", self.store / f"view-{undo}" / "payload",
                      self.store / f"ready-{undo}"):
            with self.subTest(owned=owned.name), patch.object(install_status.PackageQueries, "owner",
                                                            side_effect=lambda path: "pacman" if path == owned else None):
                status = self.fixture_status(trust)
                self.assertEqual(status["reason"], "mixed_ownership", status)
                self.assertEqual(status["capabilities"], {"update": False, "recover": False})
        admission.unlink()
        self.assert_refuses_referenced_state(trust)

    def test_recovery_refuses_contradictory_update_views(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for variant in ("undo target", "wrong undo object", "inconsistent confirmation", "missing reserved undo",
                        "missing reserved target", "selected cancellation"):
            with self.subTest(variant=variant):
                self.roots(variant)
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
                result = self.offline("--rollback")
                self.assertEqual(result.returncode, 0, result.stderr)
                with managed.open():
                    base = managed.current()
                    a = managed.view(base)["object"]
                    c = self.add_fixture_admission(managed, GEN["C"], trust.approved_policy_sha256)
                    floor = {"version": GEN["C"], "digest": c["tarball_sha256"]}
                    target = managed.reserve_update(c["object"], floor, ARCH, a)
                    undo = managed.view(target)["undo"]
                    if variant == "undo target":
                        target = undo
                    elif variant == "wrong undo object":
                        target = managed.reserve_update(c["object"], floor, ARCH, b["object"])
                    elif variant == "inconsistent confirmation":
                        confirm = managed.new_view(c["object"], floor, ARCH)
                        target = managed.new_view(c["object"], floor, ARCH, undo=undo, confirm=confirm)
                    elif variant == "missing reserved undo":
                        (self.store / f"ready-{undo}").unlink()
                    elif variant == "missing reserved target":
                        (self.store / f"ready-{target}").unlink()
                    else:
                        managed.switch(target)
                        cancelled = self.store / generations.CANCELLED
                        cancelled.unlink()
                        cancelled.symlink_to(f"view-{target}")
                    managed.journal(target, base=base)
                self.assert_refuses_referenced_state(trust)

    def test_current_reservations_must_match_without_a_journal(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for variant in ("undo with another floor", "confirmation with another undo", "missing ready confirmation",
                        "rollback selection with its own undo", "confirmed selection without undo"):
            with self.subTest(variant=variant):
                self.roots(variant)
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                _, target = self.journal_fixture_update(managed, GEN["B"], trust)
                self.run_offline("--recover")
                with managed.open():
                    view = managed.view(target)
                    a = managed.view(view["undo"])["object"]
                    b, floor = view["object"], view["floor"]
                    if variant == "missing ready confirmation":
                        (self.store / f"ready-{view['confirm']}").unlink()
                    else:
                        if variant == "undo with another floor":
                            c = self.add_fixture_admission(managed, GEN["C"], trust.approved_policy_sha256)
                            other_floor = {"version": GEN["C"], "digest": c["tarball_sha256"]}
                            undo = managed.new_view(a, other_floor, ARCH)
                            replacement = managed.new_view(b, floor, ARCH, undo=undo)
                        elif variant == "confirmation with another undo":
                            undo = managed.new_view(a, floor, ARCH)
                            confirm = managed.new_view(b, floor, ARCH, undo=undo)
                            replacement = managed.new_view(b, floor, ARCH, undo=view["undo"], confirm=confirm)
                        elif variant == "rollback selection with its own undo":
                            replacement = managed.new_view(a, floor, ARCH, undo=view["undo"])
                        else:
                            replacement = managed.new_view(b, floor, ARCH)
                        managed.switch(replacement)
                self.assert_refuses_referenced_state(trust)

    def test_switched_journal_still_checks_base_floor_and_reservations(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for damage in ("rolled-back base floor", "confirmed base undo", "duplicate target reservation"):
            with self.subTest(damage=damage):
                self.roots(damage)
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
                self.run_offline("--recover", "--rollback" if damage == "rolled-back base floor" else "--confirm")
                _, target = self.journal_fixture_update(managed, GEN["C"], trust)
                with managed.open():
                    base = managed.view(managed.current())
                    managed.switch(target)
                self.run_offline("--status")
                self.assertEqual(self.fixture_status(trust)["reason"], "interrupted_install")
                if damage == "rolled-back base floor":
                    (self.store / enrollment.floor_binding(b)[0]).unlink()
                elif damage == "confirmed base undo":
                    (self.store / f"ready-{base['undo']}").unlink()
                else:
                    (self.store / f"ready-{target}").symlink_to(f"view-{target}")
                self.assert_refuses_referenced_state(trust)

    def test_historical_cancellation_does_not_have_to_match_current_selection(self):
        trust, managed = self.bound_install()
        b, target = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--rollback")
        self.journal_fixture_update(managed, GEN["C"], trust)
        self.run_offline("--recover", "--status")
        self.assertEqual(self.fixture_status(trust)["reason"], "unconfirmed_generation")
        self.assertEqual((self.store / generations.CANCELLED).readlink(), Path(f"view-{target}"))
        client = self.store / f"object-{b['object']}" / "bin/rex-tui"
        client.parent.chmod(0o700)
        client.unlink()
        client.parent.chmod(0o500)
        self.run_offline("--status")
        status = self.fixture_status(trust)
        self.assertEqual(status["selected_version"], GEN["C"], status)
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["C"], status)
        evidence = self.store / enrollment.floor_binding(b)[0]
        with patch.object(install_status.PackageQueries, "owner",
                          side_effect=lambda path: "pacman" if path == evidence else None):
            self.assertEqual(self.fixture_status(trust)["reason"], "mixed_ownership")
        saved = evidence.read_bytes()
        evidence.unlink()
        self.assert_refuses_referenced_state(trust)
        evidence.write_bytes(saved)
        evidence.chmod(0o400)

        # Confirming C drops the cancellation of B, whose floor is lower, and deletes B's files.
        self.run_offline("--confirm")
        self.assertFalse(os.path.lexists(self.store / generations.CANCELLED))
        self.assertFalse(os.path.lexists(self.store / f"object-{b['object']}"))
        self.assertEqual(evidence.read_bytes(), saved)
        self.assertTrue((self.store / enrollment.admission_name(b["object"])).exists())
        self.journal_fixture_update(managed, GEN["D"], trust)
        self.run_offline("--status")
        self.assertEqual(self.fixture_status(trust)["reason"], "interrupted_install")
        self.run_offline("--recover", "--confirm")
        status = self.fixture_status(trust)
        self.assertEqual(status["selected_version"], GEN["D"], status)
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["D"], status)

    def prune_fixture(self, trust):
        """Leave C selected and unconfirmed, B cancelled, D admitted but not journaled, and stale scratch."""
        self.install()
        managed = generations.Install(self.f.bin, self.f.data)
        b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--rollback")
        c, _ = self.journal_fixture_update(managed, GEN["C"], trust)
        self.run_offline("--recover")
        with managed.open():
            d = self.add_fixture_admission(managed, GEN["D"], trust.approved_policy_sha256)
            # A copy sealed by a writer that stopped before admitting it.
            with (self.f.release / f"rex-ox-{GEN['D']}-linux-{ARCH}.tar.gz").open("rb") as stream, \
                    managed.staging() as staging:
                staged = payload.stage_payload(stream, staging, version=GEN["D"], arch=ARCH)
                orphan = managed.seal(staged, GEN["D"], d["tarball_sha256"], ARCH, d["commit"])
        for prefix in ("stage-", "verify-"):
            sealed = Path(tempfile.mkdtemp(prefix=prefix, dir=self.store)) / "sealed"
            sealed.mkdir()
            (sealed / "file").write_bytes(b"leftover")
            (sealed / "file").chmod(0o400)
            sealed.chmod(0o500)
        initial = json.loads(self.record.read_bytes())["initial"]["object"]
        return {"A": initial, "B": b["object"], "C": c["object"], "D": d["object"], "orphan": orphan}, (b, c, d)

    def assert_pruned(self, keys, admitted, trust, *, selected):
        names = os.listdir(self.store)
        self.assertEqual({name for name in names if name.startswith("object-")},
                         {f"object-{keys[label]}" for label in "ACD"})
        self.assertEqual([name for name in names if name.startswith(("stage-", "verify-"))], [])
        self.assertNotIn(generations.CANCELLED, names)
        for record in admitted:
            self.assertIn(enrollment.admission_name(record["object"]), names)
            self.assertIn(enrollment.floor_binding(record)[0], names)
        self.run_offline("--status")
        status = self.fixture_status(trust)
        self.assertEqual((status["reason"], status["recovery"], status["selected_version"]),
                         ("fixture_discovery_ready", "verified", selected), status)
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["C"])
        d = admitted[-1]
        # The admission above the floor still names a complete release.
        release = DiscoveredRelease(d["tag"], d["commit"], ARCH, d["manifest_sha256"], "unused", d["tarball_sha256"],
                                    "2.17", discovery_policy_identity(trust))
        self.assertEqual(self.fixture_status(trust, release), status["identity"])

    def test_confirm_deletes_releases_the_selection_can_no_longer_reach(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        keys, admitted = self.prune_fixture(trust)
        self.run_offline("--confirm")
        self.assert_pruned(keys, admitted, trust, selected=GEN["C"])
        names = os.listdir(self.store)
        self.assertEqual(sum(name.startswith("view-") for name in names), 2)
        self.assertEqual(sum(name.startswith("ready-") for name in names), 1)
        # The kept copy of D installs without staging it again.
        managed = generations.Install(self.f.bin, self.f.data)
        d = admitted[-1]
        with managed.open():
            base = managed.current()
            target = managed.reserve_update(d["object"], {"version": GEN["D"], "digest": d["tarball_sha256"]}, ARCH,
                                            keys["C"])
            managed.journal(target, base=base)
        self.run_offline("--recover", "--confirm")
        self.assertEqual(self.fixture_status(trust)["selected_version"], GEN["D"])
        self.assertEqual({name for name in os.listdir(self.store) if name.startswith("object-")},
                         {f"object-{keys[label]}" for label in "ACD"})

    def test_only_a_settled_selection_is_pruned(self):
        trust, managed = self.bound_install()
        leftover = Path(tempfile.mkdtemp(prefix="stage-", dir=self.store))
        scratch = leave_writer_scratch(self.store)
        _, target = self.journal_fixture_update(managed, GEN["B"], trust)
        record = json.loads(self.record.read_bytes())
        with managed.open():
            enrollment.prune(managed, record)
        self.assertTrue(leftover.exists())
        self.assertTrue((self.store / f"ready-{target}").exists())
        # This --confirm only finishes the update, so B is not confirmed yet.
        result = self.offline("--confirm")
        self.assertIn("Interrupted update finished", result.stdout)
        self.assertTrue(leftover.exists())
        self.assertTrue(all(os.path.lexists(self.store / name) for name in scratch))
        self.run_offline("--confirm")
        self.assertFalse(leftover.exists())
        self.assertFalse([name for name in scratch if os.path.lexists(self.store / name)])

    def test_confirm_keeps_a_cancellation_above_the_selection(self):
        trust, managed = self.bound_install()
        b, target = self.journal_fixture_update(managed, GEN["B"], trust)
        self.run_offline("--rollback", "--confirm")
        self.assertEqual((self.store / generations.CANCELLED).readlink(), Path(f"view-{target}"))
        self.assertTrue((self.store / f"object-{b['object']}").exists())
        status = self.fixture_status(trust)
        self.assertEqual((status["selected_version"], status["identity"]["effective_floor"]["version"]),
                         (GEN["A"], GEN["B"]), status)
        release = DiscoveredRelease(b["tag"], b["commit"], ARCH, b["manifest_sha256"], "unused", b["tarball_sha256"],
                                    "2.17", discovery_policy_identity(trust))
        with self.assertRaisesRegex(ValueError, "already verified"):
            self.fixture_status(trust, release)

    def test_confirm_succeeds_when_some_old_files_cannot_be_deleted(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        pruning = self.f.root / "pruning.sh"
        entry = "\ntry:\n    main(sys.argv"
        pruning.write_text(self.injected.read_text().replace(entry, PRUNE_HOOKS + entry))
        # One directory inside the loop, then the cancelled link that is removed before the loop starts.
        for step, fault in (("before:rmdir:stage:1", "EACCES"), ("before:unlink:cancelled:1", "EIO")):
            with self.subTest(step=step):
                self.roots(f"undeletable-{fault}")
                keys, admitted = self.prune_fixture(trust)
                env = {"HOME": self.env["HOME"], "PATH": str(self.f.root / "offline-tools"), "TMPDIR": "/dev/null",
                       "REX_OX_BIN": str(self.f.bin), "XDG_DATA_HOME": str(self.f.data),
                       "REX_TEST_EVENTS": str(self.events), "REX_TEST_STEP": step, "REX_TEST_FAULT": fault}
                result = SIGNED["run_install_command"](["/bin/sh", pruning, "--confirm"], cwd=self.f.root, env=env,
                                                       timeout=self.f.installer_timeout)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"Confirmed Rex Ox {GEN['C']}.", result.stdout)
                self.assertIn("Run --confirm again later", result.stdout)
                left = [name for name in os.listdir(self.store) if name.startswith("stage-")]
                if fault == "EACCES":
                    # Everything else was still deleted.
                    self.assertEqual(len(left), 1, left)
                    self.assertNotIn(generations.CANCELLED, os.listdir(self.store))
                else:
                    self.assertIn(generations.CANCELLED, os.listdir(self.store))
                status = self.fixture_status(trust)
                self.assertEqual((status["reason"], status["selected_version"], status["pending"]),
                                 ("fixture_discovery_ready", GEN["C"], "none"), status)
                result = self.offline("--confirm")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotIn("Run --confirm again later", result.stdout)
                self.assert_pruned(keys, admitted, trust, selected=GEN["C"])

    def test_interrupted_pruning_leaves_a_usable_store(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        pruning = self.f.root / "pruning.sh"
        entry = "\ntry:\n    main(sys.argv"
        pruning.write_text(self.injected.read_text().replace(entry, PRUNE_HOOKS + entry))

        def confirm(step):
            self.events.unlink(missing_ok=True)
            env = {"HOME": self.env["HOME"], "PATH": str(self.f.root / "offline-tools"), "TMPDIR": "/dev/null",
                   "REX_OX_BIN": str(self.f.bin), "XDG_DATA_HOME": str(self.f.data),
                   "REX_TEST_EVENTS": str(self.events), "REX_TEST_STEP": step, "REX_TEST_FAULT": "kill" if step else ""}
            return SIGNED["run_install_command"](["/bin/sh", pruning, "--confirm"], cwd=self.f.root, env=env,
                                                 timeout=self.f.installer_timeout)

        self.roots("traced")
        keys, admitted = self.prune_fixture(trust)
        result = confirm("")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_pruned(keys, admitted, trust, selected=GEN["C"])
        events = self.events.read_text().splitlines()
        events = events[events.index("after:replace:current:1") + 1:]
        top = re.compile(r"(before|after):rmdir:(view|object|stage|verify):[0-9]+")
        removed = [event for event in events if top.fullmatch(event)]
        inside = [event for event in events if event.startswith("before:unlink:")
                  and not event.startswith(("before:unlink:cancelled:", "before:unlink:reserved-pointer:"))]
        links = [f"{when}:unlink:{name}:1" for name in ("cancelled", "reserved-pointer") for when in ("before", "after")]
        renames = [event for event in events if ":rename_noreplace:stage:" in event]
        steps = [*links, *renames[:2], inside[0], "after:unlink:.files.json:1", removed[0], removed[1], removed[-1]]
        self.assertTrue(set(steps) <= set(events), (steps, events))
        for index, step in enumerate(steps):
            with self.subTest(step=step):
                self.roots(f"killed-{index}")
                keys, admitted = self.prune_fixture(trust)
                result = confirm(step)
                self.assertEqual(result.returncode, 128 + signal.SIGKILL, result.stderr)
                # A release leaves its own name before any of its files go.
                self.assertEqual([path.name for path in self.store.glob("object-*")
                                  if not (path / ".files.json").exists()], [])
                status = self.fixture_status(trust)
                self.assertEqual((status["reason"], status["recovery"], status["selected_version"]),
                                 ("fixture_discovery_ready", "verified", GEN["C"]), status)
                self.run_offline("--status", "--recover")
                previous = self.offline("--previous-bin")
                self.assertEqual(previous.stdout.strip(), str(self.store / f"object-{keys['A']}" / "bin"))
                self.run_offline("--rollback")
                self.assertEqual(self.fixture_status(trust)["selected_version"], GEN["A"])
                # Confirming the earlier release finishes the cleanup. C stays as the floor.
                self.run_offline("--confirm")
                self.assert_pruned(keys, admitted, trust, selected=GEN["A"])

    def test_discarded_floor_payload_can_be_missing_after_rollback(self):
        trust, managed = self.bound_install()
        admitted, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        result = self.offline("--recover")
        self.assertEqual(result.returncode, 0, result.stderr)
        client = self.store / f"object-{admitted['object']}" / "bin/rex-tui"
        client.parent.chmod(0o700)
        client.unlink()
        client.parent.chmod(0o500)
        result = self.offline("--rollback")
        self.assertEqual(result.returncode, 0, result.stderr)
        result = self.offline("--status")
        self.assertEqual(result.returncode, 0, result.stderr)
        status = self.fixture_status(trust)
        self.assertEqual(status["selected_version"], GEN["A"], status)
        self.assertEqual(status["recovery"], "verified")
        self.assertEqual(status["capabilities"], {"update": True, "recover": False}, status)
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["B"])

    def test_current_floor_evidence_is_required_even_with_a_higher_cancelled_floor(self):
        trust, managed = self.bound_install()
        b, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        for action in ("--recover", "--rollback"):
            result = self.offline(action)
            self.assertEqual(result.returncode, 0, result.stderr)
        self.journal_fixture_update(managed, GEN["C"], trust)
        result = self.offline("--rollback")
        self.assertEqual(result.returncode, 0, result.stderr)
        status = self.fixture_status(trust)
        self.assertEqual(status["identity"]["effective_floor"]["version"], GEN["C"])
        index = self.store / enrollment.floor_binding(b)[0]
        for owned in (index, self.store / enrollment.admission_name(b["object"]),
                      self.store / f"object-{b['object']}" / ".files.json"):
            with self.subTest(owned=owned.name), patch.object(install_status.PackageQueries, "owner",
                                                            side_effect=lambda path: "pacman" if path == owned else None):
                status = self.fixture_status(trust)
                self.assertEqual(status["reason"], "mixed_ownership", status)
                self.assertEqual(status["capabilities"], {"update": False, "recover": False})
        index.unlink()
        result = self.offline("--status")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        status = self.fixture_status(trust)
        self.assertEqual(status["reason"], "invalid_enrollment", status)
        self.assertEqual(status["capabilities"], {"update": False, "recover": False})

    def test_cancellation_flushes_floor_before_removing_journal(self):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        for fault in ("", "EIO"):
            with self.subTest(fault=fault):
                self.roots(fault or "flush")
                self.install()
                managed = generations.Install(self.f.bin, self.f.data)
                _, target = self.journal_fixture_update(managed, GEN["B"], trust)
                journal = self.store / generations.PLAN
                before = journal.read_bytes()
                selector = (self.store / "current").readlink()
                self.events.unlink()
                self.env.update(REX_TEST_STEP="before:fsync:store:2" if fault else "", REX_TEST_FAULT=fault)
                result = self.f.run_installer("--rollback", installer=self.injected)
                self.env.update(REX_TEST_STEP="", REX_TEST_FAULT="")
                events = self.events.read_text().splitlines()
                renamed = events.index("after:replace:cancelled:1")
                self.assertEqual((self.store / generations.CANCELLED).readlink(), Path(f"view-{target}"))
                if fault:
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn("An install file could not be read or saved", result.stderr)
                    self.assertIn("before:fsync:store:2", events[renamed + 1:])
                    self.assertNotIn("after:unlink:transaction.json:1", events)
                    self.assertEqual(journal.read_bytes(), before)
                    result = self.offline("--recover")
                else:
                    removed = events.index("after:unlink:transaction.json:1", renamed + 1)
                    self.assertIn("after:fsync:store:2", events[renamed + 1:removed])
                    self.assertIn("after:fsync:store:3", events[removed + 1:])
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual((self.store / "current").readlink(), selector)
                self.assertFalse(journal.exists())
                self.assertEqual(self.fixture_status(trust)["identity"]["effective_floor"]["version"], GEN["B"])

    def assert_complete(self):
        status = self.status()
        self.assertEqual(status["reason"], "fixture_enrollment", status)
        self.assertEqual(status["recovery"], "verified")
        self.assertEqual(status["capabilities"], {"update": False, "recover": False})
        self.assertEqual(status["pending"], "none")
        self.assertFalse(self.prep.exists())
        self.assertFalse((self.store / "transaction.json").exists())
        return status

    def test_exact_tag_install_publishes_paired_markers_and_offline_rescue(self):
        self.env["REX_TEST_REPLACE_ARCHIVE"] = "1"
        self.install()
        self.f.assert_requests(self.metadata.name, self.metadata.name + ".sigstore.json", self.archive.name)
        status = self.assert_complete()
        record = json.loads(self.record.read_bytes())
        self.assertEqual(status["identity"]["enrollment"], record)
        self.assertEqual(record["bootstrap"]["sha256"], sha256(self.trust.read_bytes()).hexdigest())
        self.assertIsNone(record["discovery"])
        for label, root in (("bin", self.f.bin), ("data", self.f.data)):
            info = root.stat()
            self.assertEqual(record["roots"][label], {"path": str(root), "dev": info.st_dev, "ino": info.st_ino})
            marker = root / RECEIPT
            self.assertEqual(json.loads(marker.read_bytes()), {"schema": 2, "kind": "tarball",
                             "bin": str(self.f.bin), "data": str(self.f.data)})
            self.assert_mode(marker, 0o600)
        self.assert_mode(self.record, 0o400)
        self.assert_mode(self.rescue, 0o500)
        self.assertEqual(stat.S_IMODE(self.store.stat().st_mode), 0o700)
        for name in ("render-first", "render-second"):
            output = self.f.root / name
            subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "recovery_release.py", output],
                           check=True, env=self.env)
            rendered = output.read_bytes()
            self.assertEqual(rendered, self.rescue.read_bytes())
            self.assertEqual(record["recovery"], {"name": self.rescue.name, "abi": 1,
                                                 "sha256": sha256(rendered).hexdigest()})
        initial = record["initial"]
        self.assertEqual(initial["tag"], TAG)
        self.assertEqual(initial["commit"], GEN["COMMIT"])
        self.assertEqual(initial["arch"], ARCH)
        self.assertEqual(initial["manifest_sha256"], sha256(self.metadata.read_bytes()).hexdigest())
        self.assertEqual(initial["tarball_sha256"], sha256(self.archive.read_bytes()).hexdigest())
        admission = self.store / f"admitted-{initial['object']}.json"
        self.assert_mode(admission, 0o400)
        self.assertEqual(initial["admission_sha256"], sha256(admission.read_bytes()).hexdigest())
        obj = self.store / f"object-{initial['object']}"
        index = obj / ".files.json"
        self.assertEqual(json.loads(admission.read_bytes())["files_sha256"], sha256(index.read_bytes()).hexdigest())
        self.assertEqual(json.loads(index.read_bytes())["commit"], GEN["COMMIT"][:7])
        for name, (_, content) in self.files.items():
            if name.endswith(".desktop"):
                content = content.replace(b"Exec=rex-gui", f'Exec="{self.f.bin}/rex-gui"'.encode())
            self.assertEqual((obj / name).read_bytes(), content)
        release = {"arch": ARCH, "version": TAG[1:], "archive_sha256": initial["tarball_sha256"]}
        floor = self.store / f"floor-{sha256(receipt_bytes(release)).hexdigest()}.json"
        self.assert_mode(floor, 0o400)
        self.assertEqual(json.loads(floor.read_bytes()), {"schema": 1, **release, "admission": initial["object"],
                         "admission_sha256": initial["admission_sha256"]})
        for client in ("rex-gui", "rex-tui"):
            path = self.f.bin / client
            self.assertTrue(path.is_symlink())
            self.assertEqual(path.resolve(), obj / "bin" / client)
            result = subprocess.run([path], capture_output=True, text=True, check=True)
            self.assertEqual(result.stdout.strip(), f"opened {client} {TAG[1:]}")
        self.assertIn("Update authorization is not enabled", self.offline("--status").stdout)
        self.assertIn("Confirmed", self.offline("--confirm").stdout)
        self.assertIn("no earlier release", self.offline("--rollback").stdout)
        self.assertIn("no earlier release", self.offline("--previous-bin").stderr)
        self.assertNotEqual(self.offline(TAG).returncode, 0)

    def assert_mode(self, path, mode):
        info = path.lstat()
        self.assertTrue(stat.S_ISREG(info.st_mode))
        self.assertEqual((info.st_uid, info.st_nlink, stat.S_IMODE(info.st_mode)), (os.getuid(), 1, mode))

    def assert_durable_publication(self, trace, *, migrate=False):
        # A killed process leaves dirty pages readable. Check the durability
        # contract separately, with a bounded window for each required flush.
        events = [event.removeprefix("after:").rsplit(":", 1)[0]
                  for event in trace if event.startswith("after:")]
        offset = 0

        def until(boundary):
            nonlocal offset
            self.assertIn(boundary, events[offset:])
            end = events.index(boundary, offset)
            phase = events[offset:end]
            offset = end + 1
            return phase

        def ordered(phase, *expected):
            for event in expected:
                self.assertIn(event, phase, f"Missing or out of order: {event} in {expected}")
                phase = phase[phase.index(event) + 1:]

        stage = until("rename_noreplace:object")
        files = [f"fsync:stage/{name}" for name in self.files]
        self.assertCountEqual([event for event in stage if event.startswith("fsync:stage/")],
                              [*files, "fsync:stage/.files.json"])
        for file in files:
            ordered(stage, "fsync:bin", file, "fsync:stage/.files.json")
        tree = until("symlink:payload")
        directories = {parent for name in self.files for parent in Path("object", name).parents} - {Path(".")}
        for path in directories - {Path("object")}:
            ordered(tree, f"fsync:{path}", f"fsync:{path.parent}", "fsync:store")
        ordered(tree, "fsync:stage", "fsync:store")
        ordered(until("symlink:reserved-pointer"), "fsync:view/receipt.json", "fsync:view")
        ordered(until(f"rename_noreplace:{enrollment.PREPARATION}"), "fsync:store", "fsync:.enroll")
        for name in (enrollment.RESCUE, "admitted", "floor"):
            ordered(until(f"rename_noreplace:{name}"), "fsync:store", "fsync:.enroll")
        ordered(until("rename_noreplace:transaction.json"), "fsync:store", "fsync:plan")
        ordered(until("rename_noreplace:current"), "fsync:store")
        receipt_rename = "replace" if migrate else "rename_noreplace"
        ordered(until(f"{receipt_rename}:{RECEIPT}"), "fsync:store", "fsync:bin/marker-temp")
        ordered(until(f"{receipt_rename}:{RECEIPT}"), "fsync:bin", "fsync:data/marker-temp")
        previous = "data"
        for name in destinations("tarball", self.f.bin, self.f.data):
            path = Path(name)
            ordered(until(f"{'replace' if migrate else 'symlink'}:{path.name}"), f"fsync:{previous}")
            previous = path.parent
        ordered(until("unlink:transaction.json"), f"fsync:{previous}")
        ordered(until(f"rename_noreplace:{enrollment.ENROLLMENT}"), "fsync:store", "fsync:.enroll")
        ordered(until(f"unlink:{enrollment.PREPARATION}"), "fsync:store")
        ordered(events[offset:], "fsync:store")

    def test_interruption_at_publication_and_flush_boundaries(self):
        self.check_publication_matrix(migrate=False)

    def test_interrupted_v1_migration_preserves_the_installed_release(self):
        self.check_publication_matrix(migrate=True)

    def test_resumed_migration_flushes_receipts_and_already_replaced_links(self):
        paths = destinations("tarball", self.f.bin, self.f.data)
        last = Path(next(reversed(paths)))
        for stop, flush, boundary in (
                (f"replace:{RECEIPT}:2", "data", "replace:rex-gui"),
                (f"replace:{last.name}:1", str(last.parent), "unlink:transaction.json")):
            with self.subTest(stop=stop):
                self.roots(stop.replace(":", "-"))
                self.install_v1()
                self.install(f"after:{stop}", "kill", migrate=True)
                if stop.startswith(f"replace:{last.name}:"):
                    status = self.status()
                    self.assertEqual(status["reason"], "interrupted_install", status)
                    self.assertEqual(status["pending"], "interrupted")
                    self.assertEqual(status["recovery"], "unverified")
                    self.assertIsNone(status["identity"])
                    self.assertEqual(status["actions"], [])
                    self.assertIn("Run sh install-release.sh --status", status["guidance"])
                result = self.offline("--recover", external=True, trace=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                trace = [line.removeprefix("after:").rsplit(":", 1)[0]
                         for line in self.events.read_text().splitlines() if line.startswith("after:")]
                self.assertNotIn(stop.rsplit(":", 1)[0], trace)
                self.assertIn(f"fsync:{flush}", trace[:trace.index(boundary)])
                self.assert_complete()

    def check_publication_matrix(self, *, migrate):
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        if migrate:
            self.install_v1()
        self.install(migrate=migrate)
        events = self.events.read_text().splitlines()
        self.assert_durable_publication(events, migrate=migrate)
        synced = {"store", "stage", "object", "view", ".enroll", "plan", "bin", "data"}
        public = {path.name for path in destinations("tarball", self.f.bin, self.f.data).values()}
        steps = []
        for event in events:
            _, op, name, _ = event.split(":", 3)
            if (op == "rename_noreplace" or (op == "symlink" and (migrate or name != "entry-temp"))
                    or (migrate and ((op == "mkdir" and name == STORE)
                                     or (op == "replace" and name in {RECEIPT, *public})))
                    or (op == "unlink" and name in ("transaction.json", enrollment.PREPARATION))
                    or (op == "fsync" and name.split("/", 1)[0] in synced)):
                steps.append(event)
        faults = [(step, "kill") for step in steps]
        faults += [(f"before:rename_noreplace:{name}:1", error)
                   for name in (enrollment.RESCUE, "admitted", "floor", "transaction.json", "current", enrollment.ENROLLMENT)
                   for error in ("ENOSPC", "EIO")]
        faults += [(f"before:fsync:{name}", error) for name, error in (
            ("stage/.files.json:1", "ENOSPC"), ("object/bin:1", "EIO"), ("view:1", "EIO"),
            (".enroll:1", "ENOSPC"), (".enroll:2", "EIO"), ("plan:1", "EIO"),
            ("data/marker-temp:1", "ENOSPC"), ("data/applications:1", "EIO"), (".enroll:5", "ENOSPC"))]
        faults += [(step, "EIO") for step in steps if step.startswith("before:fsync:store:")]
        if migrate:
            faults += [(f"before:replace:{name}:1", error) for name in (RECEIPT, "rex-tui")
                       for error in ("ENOSPC", "EIO")]
        print(f"\nChecking {len(faults)} interrupted {'migration' if migrate else 'enrollment'} attempts.",
              file=sys.stderr)
        # Status checks patch process-wide state, so use separate processes.
        # Read results in trace order so failures are reported consistently.
        workers = min(4, len(os.sched_getaffinity(0)))
        with ProcessPoolExecutor(workers, mp_context=multiprocessing.get_context("spawn")) as pool:
            pending = [pool.submit(self.run_publication_case, self.f.root, self.metadata.name, trust,
                                   number, step, fault, migrate=migrate)
                       for number, (step, fault) in enumerate(faults)]
            for (step, fault), case in zip(faults, pending, strict=True):
                timed_out = False
                with self.subTest(step=step, fault=fault):
                    try:
                        case.result()
                    except subprocess.TimeoutExpired:
                        timed_out = True
                        raise
                if timed_out:
                    for remaining in pending:
                        remaining.cancel()
                    return

    @classmethod
    def run_publication_case(cls, seed, metadata_name, trust, number, step, fault, *, migrate):
        case = cls()
        with tempfile.TemporaryDirectory(prefix="rex-ox-enrollment-case-") as directory:
            case.f = SIGNED["SignedInstallTests"]()
            case.f.set_up_paths(directory)
            case.set_up_enrollment_paths()
            # Reuse the renderings without giving a case a writable alias to
            # the installers, signing key, or trust files used by other cases.
            root = case.f.root
            for name in ("old", "old.pub", "standalone.sh", "bound.sh", "interrupt.sh",
                         "policy.json", "fixture-root.json", "fixture-signers",
                         "discovery-policy.json", "discovery-root.json"):
                shutil.copy(seed / name, root / name)
            shutil.copytree(seed / "tools", case.f.tools, symlinks=True, dirs_exist_ok=True)
            shutil.copytree(seed / "release", case.f.release, dirs_exist_ok=True)
            case.f.old = root / "old"
            case.f.installer = root / "standalone.sh"
            case.installer = root / "bound.sh"
            case.injected = root / "interrupt.sh"
            case.trust = root / "policy.json"
            case.env["REX_TEST_SIGNERS"] = str(root / "fixture-signers")
            case.metadata = case.f.release / metadata_name
            # Fault cases only need proof that they reached the target. The
            # uninterrupted run still records the full durability trace.
            case.env["REX_TEST_TARGET_ONLY"] = "1"
            case.check_interrupted_install(trust, number, step, fault, migrate=migrate)

    def check_interrupted_install(self, trust, number, step, fault, *, migrate):
        self.roots(f"stop-{number}")
        paths = list(destinations("tarball", self.f.bin, self.f.data).values())
        if migrate:
            self.install_v1()
            files = [path.read_bytes() for path in paths]
        result = self.install(step, fault, migrate=migrate)
        if migrate:
            self.assertEqual([path.read_bytes() for path in paths], files)
        if fault == "kill":
            self.assertEqual(result.returncode, 128 + signal.SIGKILL, result.stderr)
        elif fault == "ENOSPC":
            self.assertIn("disk is full", result.stderr)
        else:
            self.assertIn("An install file could not be read or saved", result.stderr)
        status = self.fixture_status(trust)
        if status is not None and (self.prep.exists() or not self.record.exists()):
            self.assertFalse(status["capabilities"]["update"])
            if status["capabilities"]["recover"]:
                self.assertEqual(status["recovery"], "verified")
                self.assertEqual(status["actions"], ["--recover"])
                self.assertIn("no earlier version to go back to", status["guidance"])
            else:
                self.assertEqual(status["actions"], [])
            if self.prep.exists():
                self.assertEqual(status["pending"], "interrupted", status)
        requests = self.f.requests()
        can_finish = self.prep.exists() or self.record.exists()
        original = not self.rescue.exists() or number % 2 == 0
        result = self.offline("--recover", external=original)
        self.assertEqual(self.f.requests(), requests)
        if can_finish:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(self.fixture_status(trust)["capabilities"]["update"])
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Nothing was adopted", result.stderr)
            self.assertFalse(self.record.exists())
            self.assertFalse(os.path.lexists(self.store / "current"))
            if migrate:
                self.assertFalse(any(path.is_symlink() for path in paths))
            else:
                self.assertFalse(os.path.lexists(self.f.bin / "rex-gui"))
        if migrate:
            self.assertEqual([path.read_bytes() for path in paths], files)
            self.assertEqual(all(path.is_symlink() for path in paths), can_finish)

    def test_object_seals_every_directory_without_scanning(self):
        self.env["REX_TEST_SCAN_FAILURE"] = "1"
        self.install()
        obj = next(self.store.glob("object-*"))
        for path in {parent for name in self.files for parent in (obj / name).parents if parent.is_relative_to(obj)}:
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o500, path.relative_to(obj))
        self.assert_complete()

    def test_marker_flush_error_cleans_up_the_created_temporary(self):
        self.install("before:fsync:data/marker-temp:1", "ENOSPC")
        self.assertFalse((self.f.data / RECEIPT).exists())
        self.assertEqual(list(self.f.data.glob(".rex-ox-link-*")), [])
        result = self.offline("--recover", external=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_complete()

    def test_marker_temp_collision_keeps_the_unrelated_file(self):
        self.env["REX_TEST_TEMP_COLLISION"] = "1"
        result = self.f.run_installer(TAG, installer=self.injected)
        self.assertNotEqual(result.returncode, 0)
        collision, = self.f.bin.glob(".rex-ox-link-*")
        self.assertEqual(collision.read_bytes(), b"unrelated file")
        self.assertFalse((self.f.bin / RECEIPT).exists())
        self.assertFalse(self.record.exists())
        self.assertFalse(self.status()["capabilities"]["recover"])

    def test_rescue_collision_at_no_replace_preserves_destination(self):
        self.env["REX_TEST_RENAME_COLLISION"] = enrollment.RESCUE
        result = self.f.run_installer(TAG, installer=self.injected)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.rescue.read_bytes(), b"unrelated file")
        self.assertEqual(list(self.store.glob(".enroll-*")), [])
        self.assertFalse(os.path.lexists(self.store / "current"))
        self.assertFalse(self.record.exists())
        self.assertFalse(self.status()["capabilities"]["recover"])

    def test_missing_rescue_after_journal_or_selection_requires_backup(self):
        for stop in ("before:rename_noreplace:current:1", "after:unlink:transaction.json:1", ""):
            with self.subTest(stop=stop):
                self.roots(stop.replace(":", "-") or "complete")
                self.install(stop, "kill")
                self.rescue.unlink()
                result = self.offline("--recover", external=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("recovery script is missing or damaged", result.stderr)
                self.assertIn("backup", result.stderr)
                self.assertIn("empty roots", result.stderr)
                self.assertFalse(self.rescue.exists())
                self.assertFalse(self.status()["capabilities"]["recover"])

    def test_unknown_rescue_collision_is_preserved_and_never_selected(self):
        self.install("before:rename_noreplace:recovery-v1.sh:1", "ENOSPC")
        self.rescue.write_bytes(b"unrelated file")
        self.rescue.chmod(0o500)
        result = self.offline("--recover", external=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("evidence does not match", result.stderr)
        self.assertEqual(self.rescue.read_bytes(), b"unrelated file")
        self.assertFalse(os.path.lexists(self.store / "current"))
        self.assertFalse(self.record.exists())

    def test_damaged_rescue_floor_admission_or_object_never_verifies(self):
        self.install()
        init = json.loads(self.record.read_bytes())["initial"]
        obj = self.store / f"object-{init['object']}"
        for path, bad in ((self.rescue, b"changed"), (self.record, b"x" * (128 * 1024 + 1)),
                          (next(self.store.glob("floor-*.json")), receipt_bytes({"schema": 1})),
                          (self.store / f"admitted-{init['object']}.json", receipt_bytes({"schema": True})),
                          (obj / GEN["install_status"].payload.DESKTOP, b"Exec=forged\n"),
                          (obj / "bin/rex-tui", b"forged ELF")):
            with self.subTest(path=path.name):
                old, mode = path.read_bytes(), stat.S_IMODE(path.stat().st_mode)
                path.chmod(0o600)
                path.write_bytes(bad)
                path.chmod(mode)
                self.assertEqual(self.status()["capabilities"], {"update": False, "recover": False})
                result = self.offline("--recover", external=True)
                self.assertNotEqual(result.returncode, 0)
                if path == self.rescue:
                    self.assertIn("recovery script is missing or damaged", result.stderr)
                    self.assertIn("backup", result.stderr)
                self.assertEqual(path.read_bytes(), bad)
                path.chmod(0o600)
                path.write_bytes(old)
                path.chmod(mode)
        self.assert_complete()

    def test_rescue_mode_and_links_are_checked_even_if_bytes_match(self):
        self.install()
        saved = self.rescue.with_name("saved-rescue")
        self.rescue.rename(saved)
        for label in ("symlink", "hardlink", "wrong-mode"):
            with self.subTest(label=label):
                if label == "symlink":
                    self.rescue.symlink_to(saved)
                elif label == "hardlink":
                    self.rescue.hardlink_to(saved)
                else:
                    self.rescue.write_bytes(saved.read_bytes())
                    self.rescue.chmod(0o700)
                self.assertFalse(self.status()["capabilities"]["recover"])
                self.assertNotEqual(self.offline("--recover", external=True).returncode, 0)
                self.rescue.unlink()
        saved.rename(self.rescue)
        self.assert_complete()

    def test_unadmitted_object_cannot_be_selected_by_an_old_writer(self):
        self.install()
        admitted = json.loads(self.record.read_bytes())["initial"]["object"]
        before = self.store / f"object-{admitted}"
        key = "c" * 32
        shutil.copytree(before, self.store / f"object-{key}")
        generations = install_status.generations
        managed = generations.Install(self.f.bin, self.f.data)
        with patch.dict(os.environ, self.env, clear=True), managed.open(lock=False):
            view = managed.view(managed.current())
            other = managed.new_view(key, view["floor"], ARCH)
            managed.switch(other)
        self.assertEqual((self.f.bin / "rex-gui").read_bytes(), (before / "bin/rex-gui").read_bytes())
        self.assertFalse(self.status()["capabilities"]["recover"])
        self.assertNotEqual(self.offline("--recover", external=True).returncode, 0)

    def test_split_mount_recovery_after_real_enospc(self):
        directory = os.environ.get("REX_TEST_DATA_MOUNT")
        if not directory:
            self.skipTest("set REX_TEST_DATA_MOUNT to an empty private tmpfs of at most 32 MiB")
        mount = Path(directory)
        stats = os.statvfs(mount)
        fs = subprocess.check_output(["stat", "-f", "-c", "%T", mount], text=True).strip()
        if (fs != "tmpfs" or stat.S_IMODE(mount.stat().st_mode) != 0o700 or any(mount.iterdir())
                or stats.f_blocks * stats.f_frsize > 32 * 1024 * 1024):
            self.skipTest("refusing to fill anything but an empty, small private tmpfs")
        for migrate in (False, True):
            with self.subTest(migrate=migrate), tempfile.TemporaryDirectory(dir=mount, prefix="enrollment-data-") as data:
                self.roots(f"split-{migrate}")
                self.f.data = Path(data)
                self.env["XDG_DATA_HOME"] = data
                self.assertNotEqual(self.f.data.stat().st_dev, self.f.root.stat().st_dev)
                if migrate:
                    self.install_v1()
                op = "replace" if migrate else "rename_noreplace"
                self.install(f"before:{op}:{RECEIPT}:2", "kill", migrate=migrate)
                filler = self.f.data / "filler"
                with filler.open("wb", buffering=0) as stream:
                    with self.assertRaises(OSError) as failure:
                        for _ in range(stats.f_blocks + 1):
                            stream.write(bytes(stats.f_frsize))
                    self.assertEqual(failure.exception.errno, errno.ENOSPC)
                try:
                    result = self.offline("--recover", external=True)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn("disk is full", result.stderr)
                    self.assertFalse(self.status()["capabilities"]["recover"])
                    self.assertFalse(self.record.exists())
                finally:
                    filler.unlink()
                result = self.offline("--recover")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assert_complete()

    def snapshot_install(self):
        snapshot = {}
        for path in self.f.bin.parent.rglob("*"):
            info = path.lstat()
            data = (path.readlink() if path.is_symlink() else path.read_bytes()
                    if stat.S_ISREG(info.st_mode) else None)
            snapshot[path] = (info.st_ino, info.st_uid, info.st_mode, info.st_nlink, data)
        return snapshot

    def test_migration_refuses_unproved_v1_files_without_mutation_or_preflight(self):
        for change in ("client", "icon", "launcher", "missing_file", "missing_receipt", "receipt_both",
                       "receipt_one", "mode", "symlink", "hardlink", "package", "source", "store", "tag"):
            with self.subTest(change=change):
                self.roots(change)
                self.install_v1()
                marker = self.f.root / f"preflight-{change}"
                self.env["REX_TEST_PREFLIGHT"] = str(marker)
                paths = destinations("tarball", self.f.bin, self.f.data)
                client = self.f.bin / "rex-gui"
                tag = TAG
                if change in ("client", "icon", "launcher"):
                    path = {"client": client, "launcher": paths[f"data/{DESKTOP}"],
                            "icon": next(p for p in paths.values() if p.suffix == ".png")}[change]
                    original = path.read_bytes()
                    path.write_bytes(original.replace(b"Exec=", b"Exec=/forged/")
                                     if change == "launcher" else original + b"modified")
                    # An internally consistent pair of local receipts still proves nothing.
                    write_v1_receipts("tarball", self.f.bin, self.f.data, TAG[1:],
                                      sha256(self.archive.read_bytes()).hexdigest())
                elif change == "missing_file":
                    (self.f.bin / "rex-tui").unlink()
                elif change == "missing_receipt":
                    (self.f.data / RECEIPT).unlink()
                elif change == "receipt_both":
                    write_v1_receipts("tarball", self.f.bin, self.f.data, TAG[1:], "e" * 64)
                elif change == "receipt_one":
                    (self.f.data / RECEIPT).write_bytes(b"{}\n")
                elif change == "mode":
                    client.chmod(0o700)
                elif change in ("symlink", "hardlink"):
                    extra = client.with_name("other")
                    client.rename(extra)
                    getattr(client, f"{change}_to")(extra)
                elif change == "package":
                    self.f.stub("dpkg-query", '''case $3 in
*.png) printf "lab: %s\\n" "$3";;
*) printf "dpkg-query: no path found matching pattern %s\\n" "$3" >&2; exit 1;;
esac
''')
                elif change == "source":
                    write_v1_receipts("source", self.f.bin, self.f.data, TAG[1:])
                elif change == "store":
                    self.store.mkdir(mode=0o700)
                    (self.store / "current").symlink_to("view-" + "a" * 32)
                    (self.store / generations.PLAN).write_text("unrelated journal")
                else:
                    tag = "v9.9.9"
                before = self.snapshot_install()
                try:
                    self.env["REX_TEST_TAG"] = tag
                    result = self.f.run_installer("--enroll-installed", tag, installer=self.injected)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn("empty bin and data roots", result.stderr)
                    self.assertFalse(marker.exists())
                    self.assertEqual(self.snapshot_install(), before)
                finally:
                    if change == "package":
                        (self.f.tools / "dpkg-query").unlink()

    def test_migrated_release_is_a_bound_rollback_target_after_update(self):
        self.roots("special-launcher", bin_name="custom $bin%")
        trust, flags = self.discovery_inputs()
        self.render_bound(flags)
        self.install_v1()
        self.env["REX_TEST_REPLACE_ARCHIVE"] = "1"
        self.install(migrate=True)
        del self.env["REX_TEST_REPLACE_ARCHIVE"]
        status = self.fixture_status(trust)
        self.assertTrue(status["capabilities"]["update"], status)
        initial = status["identity"]["enrollment"]["initial"]
        self.assertEqual(status["identity"]["selected_admission_sha256"], initial["admission_sha256"])
        managed = generations.Install(self.f.bin, self.f.data)
        admitted, _ = self.journal_fixture_update(managed, GEN["B"], trust)
        for action in ("--recover", "--confirm", "--rollback"):
            result = self.offline(action)
            self.assertEqual(result.returncode, 0, result.stderr)
        status = self.fixture_status(trust)
        self.assertTrue(status["capabilities"]["update"], status)
        self.assertEqual(status["identity"]["selected_object"], initial["object"])
        self.assertEqual(status["identity"]["effective_floor"]["archive_sha256"], admitted["tarball_sha256"])

    def test_successful_ordinary_recovery_does_not_enroll_a_generation(self):
        self.install_unenrolled("--update")
        result = self.f.run_installer("--recover")
        self.assertEqual(result.returncode, 0, result.stderr)
        before = self.snapshot_install()
        result = self.f.run_installer("--enroll-installed", TAG, installer=self.injected)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("empty bin and data roots", result.stderr)
        result = self.offline("--recover", external=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.snapshot_install(), before)
        self.assertFalse(self.record.exists())

    def test_migration_recovery_refuses_changed_remaining_file_or_journal(self):
        for change in ("file_before_switch", "file_after_switch", "journal"):
            with self.subTest(change=change):
                self.roots(change)
                self.install_v1()
                when = "after" if change == "file_after_switch" else "before"
                self.install(f"{when}:rename_noreplace:current:1", "kill", migrate=True)
                if change == "journal":
                    journal = self.store / generations.PLAN
                    plan = json.loads(journal.read_bytes())
                    plan["old"]["files"]["bin/rex-tui"] = "f" * 64
                    journal.chmod(0o600)
                    journal.write_bytes(receipt_bytes(plan))
                    journal.chmod(0o400)
                else:
                    (self.f.bin / "rex-tui").write_bytes(b"changed")
                before = self.snapshot_install()
                result = self.offline("--recover", external=True)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertEqual(self.snapshot_install(), before)
                self.assertFalse(self.record.exists())

    def test_unreviewed_rescue_is_refused_even_when_record_matches(self):
        self.install()
        record = json.loads(self.record.read_bytes())
        self.rescue.chmod(0o700)
        self.rescue.write_bytes(self.rescue.read_bytes() + b"\n# Unreviewed bytes\n")
        self.rescue.chmod(0o500)
        record["recovery"]["sha256"] = sha256(self.rescue.read_bytes()).hexdigest()
        self.record.chmod(0o600)
        self.record.write_bytes(receipt_bytes(record))
        self.record.chmod(0o400)
        before = self.snapshot_install()
        self.assertEqual(self.status()["reason"], "rescue_unverified")
        result = self.offline("--recover", external=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.snapshot_install(), before)

    def test_supported_earlier_renderings_remain_usable(self):
        directory = os.environ.get("REX_TEST_OLDER_RECOVERY")
        if not directory:
            self.skipTest("set REX_TEST_OLDER_RECOVERY to the directory of reviewed earlier renderings")
        directory = Path(directory)
        scripts = sorted(directory.glob("*.sh"))
        bound_scripts = sorted((directory / "discovery-bound").glob("*.sh"))
        self.assertTrue(scripts or bound_scripts)
        trust = None
        for number, script in enumerate(scripts + bound_scripts):
            with self.subTest(script=script.name):
                if script in bound_scripts and trust is None:
                    trust, flags = self.discovery_inputs()
                    self.render_bound(flags)
                self.roots(f"older-pin-{number}")
                self.install()
                self.rescue.unlink()
                shutil.copyfile(script, self.rescue)
                self.rescue.chmod(0o500)
                record = json.loads(self.record.read_bytes())
                record["recovery"]["sha256"] = sha256(script.read_bytes()).hexdigest()
                self.record.chmod(0o600)
                self.record.write_bytes(receipt_bytes(record))
                self.record.chmod(0o400)
                inode = self.rescue.stat().st_ino
                result = self.offline("--status")
                self.assertEqual(result.returncode, 0, result.stderr)
                if trust is not None:
                    status = self.fixture_status(trust)
                    self.assertTrue(status["capabilities"]["update"], status)
                else:
                    status = self.status()
                self.assertEqual(status["recovery"], "verified", status)
                for action in ("--status", "--recover"):
                    result = self.offline(action, external=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.rescue.stat().st_ino, inode)
                self.assertEqual(self.rescue.read_bytes(), script.read_bytes())

    def test_replay_with_different_root_inode_is_not_valid(self):
        self.install()
        saved = self.f.data.with_name("saved data")
        self.f.data.rename(saved)
        shutil.copytree(saved, self.f.data, symlinks=True)
        self.assertFalse(self.status()["capabilities"]["recover"])
        self.assertNotEqual(self.offline("--recover").returncode, 0)

    def test_rehearsal_writer_cannot_use_enrollment_or_adopt_v1(self):
        self.install()
        result = self.f.run_installer("--update", TAG)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("original trusted enrollment installer", result.stderr)
        self.assertEqual(self.f.requests(), [])
        self.assert_complete()
        self.roots("legacy")
        curl = self.f.tools / "curl"
        original = curl.read_text()
        curl.write_text(original.replace("https://release.example.invalid/download", SIGNED["RELEASES"]))
        self.f.sign(self.metadata)
        result = self.f.run_installer(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        curl.write_text(original)
        old = (self.f.bin / RECEIPT).read_bytes()
        result = self.f.run_installer(TAG, installer=self.injected)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("managed user tarball", result.stderr)
        self.assertEqual(self.f.requests(), [])
        self.assertEqual((self.f.bin / RECEIPT).read_bytes(), old)
        self.assertFalse(self.store.exists())


class ProductionEnrollmentTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-production-enrollment-")))
        self.enterContext(patch.dict(os.environ, HOME=str(self.root)))
        self.managed = generations.Install(self.root / "bin", self.root / "data")
        self.rescue = recovery_bytes()
        self.pins = reviewed_recovery_digests()
        self.policy = sha256(production_policy(TAG, GEN["COMMIT"])).hexdigest()
        self.binding = dict(enrollment.PRODUCTION_DISCOVERY_BINDING)
        archive = self.root / "payload.tar.gz"
        GEN["write_asset"](archive, f"rex-ox-{TAG[1:]}-linux-{ARCH}", SIGNED["PAYLOAD_FIXTURE"](ARCH))
        digests = {kind: "c" * 64 for kind in KINDS[ARCH]}
        digests["tar"] = sha256(archive.read_bytes()).hexdigest()
        self.manifest = encode_manifest(version=TAG[1:], arch=ARCH, commit=GEN["COMMIT"], digests=digests,
                                        min_glibc="2.17")
        self.bundle = b"synthetic verifier output\n"
        self.origin = enrollment.Origin(TAG, ARCH, GEN["COMMIT"], sha256(self.manifest).hexdigest(), digests["tar"])
        with self.managed.open(create=True, exclusive=True):
            with archive.open("rb") as stream, self.managed.staging() as staging:
                staged = payload.stage_payload(stream, staging, version=TAG[1:], arch=ARCH)
                generations.rewrite_launcher(staged, self.managed.bin)
                self.key = self.managed.publish_object(staged, TAG[1:], digests["tar"], ARCH, GEN["COMMIT"], exclusive=True)
        self.origin_dir = self.managed.store / enrollment.origin_directory(self.key)
        self.image = self.managed.store / f"object-{self.key}/bin/rex-gui"

    def prepare(self, **inputs):
        options = dict(discovery=self.binding, origin_manifest=self.manifest, origin_bundle=self.bundle)
        enrollment.prepare(self.managed, self.key, self.origin, self.policy, self.rescue, **(options | inputs))

    def authorize(self, admitted, record):
        if (admitted["profile"] != "production" or admitted["policy_sha256"] != self.policy
                or admitted["tag"] != TAG or admitted["commit"] != GEN["COMMIT"] or record["discovery"] != self.binding):
            raise ValueError(enrollment.BLOCKED)
        self.assertEqual(enrollment.read_origin_snapshots(self.managed, admitted), (self.manifest, self.bundle))

    def recover(self):
        with redirect_stdout(StringIO()) as output:
            enrollment.offline(self.managed, "--recover", self.pins, rescue=self.rescue, authorize=self.authorize)
        self.assertIn("Finished first-install recovery offline", output.getvalue())

    def status(self, **inputs):
        with patch.object(install_status, "FLATPAK_INFO", self.root / "no-flatpak-info"), \
                patch.object(install_status.ownership, "PACKAGE_QUERIES", ()), \
                patch.object(socket, "socket", side_effect=AssertionError("network I/O")), \
                patch.object(subprocess, "Popen", side_effect=AssertionError("unexpected child")), \
                self.image.open("rb") as stream:
            return install_status.inspect(stream.fileno(), rescue_digest=self.pins, **inputs)

    def test_committed_installer_refuses_mismatched_enrollment(self):
        load = runpy.run_path(SCRIPTS / "release/test-rehearsal-bootstrap.py")["load_installer"]
        with patch.dict(sys.modules):
            installer = load((SCRIPTS / "install-release.sh").read_bytes())
        with self.managed.open():
            self.prepare()
            prepared = enrollment.read_optional(self.managed, enrollment.PREPARATION)
        admitted, record = prepared["admission"], prepared["enrollment"]
        installer.authorize(admitted, record)
        for label, candidate, binding in (
            ("policy digest", admitted | {"policy_sha256": "f" * 64}, record),
            ("profile", admitted | {"profile": "test"}, record),
            ("discovery digest", admitted, record | {"discovery": self.binding | {"policy_sha256": "f" * 64}}),
        ):
            with self.subTest(label=label), self.assertRaises(ValueError) as error:
                installer.authorize(candidate, binding)
            self.assertEqual(str(error.exception), enrollment.BLOCKED)

    def test_discovery_record_matches_the_reviewed_root_and_cutoff(self):
        data = (SCRIPTS / "release/sigstore-discovery-v1.json").read_bytes()
        policy = json.loads(data)
        proofs = runpy.run_path(str(SCRIPTS / "release/check-proofs.py"))
        self.assertEqual(self.binding, {"policy_id": "sigstore-discovery-v1", "profile": policy["profile"],
                                        "policy_sha256": sha256(data).hexdigest()})
        self.assertEqual(policy["trusted_root_sha256"], proofs["ROOT_SHA256"])
        self.assertEqual(policy["trusted_root_sha256"], sha256(proofs["ROOT"].read_bytes()).hexdigest())
        self.assertEqual(policy["expires"], proofs["ROOT_REVIEW_EXPIRES"].isoformat())
        self.assertEqual((policy["repository"], policy["workflow"]), (proofs["REPOSITORY"], proofs["WORKFLOW"]))
        self.assertEqual(enrollment.MAX_ORIGIN_BUNDLE, MAX_BUNDLE_BYTES)

    def seal_release(self, version, label):
        archive = self.root / f"{label}.tar.gz"
        files = SIGNED["PAYLOAD_FIXTURE"](ARCH)
        files["share/doc/rex-ox/README.md"] = (0o644, label.encode())
        GEN["write_asset"](archive, f"rex-ox-{version}-linux-{ARCH}", files)
        digests = {kind: "c" * 64 for kind in KINDS[ARCH]}
        digests["tar"] = sha256(archive.read_bytes()).hexdigest()
        manifest = encode_manifest(version=version, arch=ARCH, commit=GEN["COMMIT"], digests=digests,
                                   min_glibc="2.17")
        with archive.open("rb") as stream, self.managed.staging() as staging:
            staged = payload.stage_payload(stream, staging, version=version, arch=ARCH)
            generations.rewrite_launcher(staged, self.managed.bin)
            key = self.managed.publish_object(staged, version, digests["tar"], ARCH, GEN["COMMIT"], exclusive=True)
        origin = enrollment.Origin(f"v{version}", ARCH, GEN["COMMIT"], sha256(manifest).hexdigest(), digests["tar"])
        return key, origin, manifest

    def test_update_admissions_need_the_production_binding_and_a_newer_version(self):
        with self.managed.open():
            self.prepare()
            self.recover()
            record = enrollment.read_optional(self.managed, enrollment.ENROLLMENT)
            older = f"{TAG[1:].rsplit('.', 1)[0]}.0"
            self.assertLess(generations.version_key(older), generations.version_key(TAG[1:]))
            policy = self.binding["policy_sha256"]
            for label, version, policy_digest, production in (
                ("accepted", GEN["B"], policy, True),
                ("test profile", GEN["B"], policy, False),
                ("other policy", GEN["B"], "f" * 64, True),
                ("same version", TAG[1:], policy, True),
                ("older version", older, policy, True),
            ):
                with self.subTest(label=label):
                    key, origin, manifest = self.seal_release(version, label.replace(" ", "-"))
                    snapshots = {"manifest": manifest, "bundle": self.bundle} if production else {}
                    admitted = enrollment.admit(self.managed, key, origin, policy_digest, **snapshots)
                    floor = {"version": version, "digest": origin.tarball_sha256}
                    if label == "accepted":
                        self.assertEqual(enrollment.read_floor(self.managed, floor, ARCH, record), admitted)
                        continue
                    with self.assertRaises(ValueError) as error:
                        enrollment.read_floor(self.managed, floor, ARCH, record)
                    self.assertEqual(str(error.exception), enrollment.BLOCKED)

    def test_origin_pair_is_durable_before_preparation(self):
        trace = []
        sync, rename = os.fsync, generations.rename_noreplace

        def flush(fd):
            sync(fd)
            trace.append(("fsync", Path(os.readlink(f"/proc/self/fd/{fd}")).name))

        def publish(source, target, **kwargs):
            rename(source, target, **kwargs)
            trace.append(("rename", target))

        with self.managed.open():
            with patch.object(os, "fsync", flush), patch.object(generations, "rename_noreplace", publish):
                self.prepare()
            pair = trace.index(("rename", self.origin_dir.name))
            directory_flush = next(i for i, (op, name) in enumerate(trace) if op == "fsync" and name.startswith(".origin-"))
            self.assertLess(trace.index(("fsync", enrollment.ORIGIN_MANIFEST)), directory_flush)
            self.assertLess(trace.index(("fsync", enrollment.ORIGIN_BUNDLE)), directory_flush)
            self.assertLess(directory_flush, pair)
            preparation = trace.index(("rename", enrollment.PREPARATION))
            self.assertIn(("fsync", STORE), trace[pair + 1:preparation])
            self.assertIsNone(self.managed.current())
            admitted = enrollment.read_optional(self.managed, enrollment.PREPARATION)["admission"]
            self.assertEqual(admitted["bundle_sha256"], sha256(self.bundle).hexdigest())
            self.assertEqual(enrollment.read_origin_snapshots(self.managed, admitted), (self.manifest, self.bundle))
        self.assertEqual(stat.S_IMODE(self.origin_dir.stat().st_mode), 0o500)
        for member in (enrollment.ORIGIN_MANIFEST, enrollment.ORIGIN_BUNDLE):
            self.assertEqual(stat.S_IMODE((self.origin_dir / member).stat().st_mode), 0o400)

    def test_rejects_incomplete_or_unreviewed_production_inputs_and_pair_collision(self):
        with self.managed.open():
            for inputs in ({"origin_manifest": None}, {"origin_bundle": None}, {"origin_bundle": b""},
                           {"origin_bundle": b"x" * (enrollment.MAX_ORIGIN_BUNDLE + 1)},
                           {"origin_manifest": b"x" * (enrollment.MAX_ORIGIN_MANIFEST + 1)},
                           {"origin_manifest": self.manifest + b" "}, {"discovery": None}, {"migrate": True},
                           {"discovery": {**self.binding, "policy_sha256": "f" * 64}}):
                with self.subTest(fields=list(inputs)), self.assertRaises(ValueError):
                    self.prepare(**inputs)
                self.assertFalse(self.origin_dir.exists())
            self.origin_dir.mkdir()
            with self.assertRaises(FileExistsError):
                self.prepare()
            self.assertEqual(list(self.origin_dir.iterdir()), [])
            self.assertFalse(list(self.managed.store.glob(".origin-*")))
            self.assertIsNone(enrollment.read_optional(self.managed, enrollment.PREPARATION))
            self.assertIsNone(self.managed.current())

    def test_journaled_install_refuses_a_competing_data_root_before_selecting(self):
        with self.managed.open():
            self.prepare()
            with patch.object(self.managed, "recover", side_effect=OSError(errno.EIO, "interrupted before selection")):
                with self.assertRaises(OSError):
                    self.recover()
            journal = self.managed.plan()
            self.assertIsNotNone(journal)
            _, receipt = receipt_paths(self.managed.bin, self.managed.data)
            competitor = {**self.managed.marker, "bin": str(self.root / "another-bin")}
            receipt.write_bytes(receipt_bytes(competitor))
            before = receipt.read_bytes()
            for action in ("--status", "--recover"):
                with self.subTest(action=action), self.assertRaisesRegex(ValueError, "enrollment evidence"):
                    enrollment.offline(self.managed, action, self.pins, rescue=self.rescue, authorize=self.authorize)
                self.assertIsNone(self.managed.current())
                self.assertEqual(self.managed.plan(), journal)
                self.assertEqual(receipt.read_bytes(), before)

    def test_corrupt_pair_blocks_offline_recovery_and_read_only_status(self):
        with self.managed.open():
            self.prepare()
            member = self.origin_dir / enrollment.ORIGIN_BUNDLE
            member.chmod(0o600)
            member.write_bytes(b"wrong proof")
            member.chmod(0o400)
            with self.assertRaisesRegex(ValueError, "enrollment evidence"):
                self.recover()
            self.assertIsNone(self.managed.current())
            member.chmod(0o600)
            member.write_bytes(self.bundle)
            member.chmod(0o400)
            self.recover()
        self.assertEqual(self.status()["reason"], "production_enrollment")
        self.origin_dir.chmod(0o700)
        member.unlink()
        member.symlink_to(enrollment.ORIGIN_MANIFEST)
        self.origin_dir.chmod(0o500)
        status = self.status()
        self.assertEqual(status["reason"], "invalid_enrollment")
        self.assertIsNone(status["identity"])
        self.assertEqual(status["capabilities"], {"recover": False, "update": False})

    def test_original_binding_recovers_offline_and_status_only_offers_guidance(self):
        with self.managed.open():
            self.prepare()
            with self.assertRaisesRegex(ValueError, "enrollment evidence"):
                with patch.object(self, "policy", "f" * 64):
                    self.recover()
            self.assertIsNone(self.managed.current())
            original_publish = enrollment.publish_record

            def interrupt(install, name, record):
                if name == enrollment.ENROLLMENT:
                    raise OSError(errno.EIO, "interrupted before final enrollment publication")
                original_publish(install, name, record)

            with patch.object(enrollment, "publish_record", interrupt), self.assertRaises(OSError):
                self.recover()
        status = self.status()
        self.assertEqual((status["reason"], status["pending"], status["recovery"]),
                         ("interrupted_install", "interrupted", "verified"))
        self.assertEqual(status["actions"], [])
        self.assertNotIn("interrupted", status)
        self.assertIn("Run sh install-release.sh --recover", status["guidance"])

        trust, _ = install_status.embedded_trust({
            "discovery-identity.json": receipt_bytes(self.binding),
            "discovery-policy.json": (SCRIPTS / "release/sigstore-discovery-v1.json").read_bytes(),
            "discovery-root.json": (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes(),
        })
        status = self.status(discovery_trust=trust)
        self.assertEqual(status["actions"], ["--recover"])
        self.assertEqual(status["interrupted"], "first_install")
        self.assertEqual(status["guidance"], "The first install didn't finish. You can finish it, "
                                             "but there's no earlier version to go back to.")

        # Move the clock past the policy expiry without requiring verifier tools or writable scratch.
        inputs = {"sigstore-root.json": (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes(),
                  "recovery-v1.sh": self.rescue, "discovery-identity.json": receipt_bytes(self.binding)}
        template = (SCRIPTS / "install-release.in.sh").read_bytes().replace(b'\nif __name__ == "__main__":', b'''
class AfterExpiry:
    @staticmethod
    def now(tz):
        from datetime import datetime
        return datetime(2030, 1, 1, tzinfo=tz)

verify.datetime = AfterExpiry

if __name__ == "__main__":''')
        installer = self.root / "original.sh"
        installer.write_bytes(render(template, inputs | status_sources(inputs) | module_sources(("release_update_feed",))))
        tools = self.root / "offline-tools"
        tools.mkdir()
        (tools / "python3").symlink_to(sys.executable)
        env = {"HOME": str(self.root), "PATH": str(tools), "TMPDIR": "/dev/null",
               "REX_OX_BIN": str(self.managed.bin), "XDG_DATA_HOME": str(self.managed.data)}
        result = subprocess.run(["/bin/sh", installer, "--recover"], capture_output=True, text=True, env=env, timeout=5)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Finished first-install recovery offline", result.stdout)
        status = self.status(compare_release=lambda *_: self.fail("production update check"))
        self.assertEqual((status["kind"], status["reason"], status["recovery"]),
                         ("generation", "production_enrollment", "verified"))
        self.assertEqual(status["capabilities"], {"recover": False, "update": False})
        self.assertEqual(status["actions"], [])
        self.assertEqual(status["selected_version"], TAG[1:])
        self.assertEqual(status["identity"]["enrollment"]["discovery"], self.binding)
        result = subprocess.run([self.managed.store / enrollment.RESCUE, "--status"], check=True, capture_output=True,
                                text=True, env=env, timeout=5)
        self.assertIn(f"Selected release: {TAG}", result.stdout)
        self.assertIn("To install a newer release, run install-release.sh --update.", result.stdout)

    def test_nonfixture_embedded_helper_refuses_changes(self):
        for files in ({}, {"discovery-identity.json": receipt_bytes(self.binding)}):
            for mode in ("--apply-fd", "--select-fd", "--restart-fd"):
                with self.subTest(mode=mode, files=list(files)), redirect_stderr(StringIO()):
                    with self.assertRaises(SystemExit) as error:
                        install_status.embedded_main(["--exe-fd", "3", mode, "4"], files)
                    self.assertEqual(error.exception.code, 2)


if __name__ == "__main__":
    os.environ.setdefault("TMPDIR", "/var/tmp")
    unittest.main(verbosity=2)
