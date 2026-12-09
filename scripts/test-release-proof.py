#!/usr/bin/env python3
"""Verify disposable Sigstore releases with no external network or release credentials."""

import argparse
from contextlib import ExitStack, contextmanager, redirect_stderr, redirect_stdout
from datetime import date
from fnmatch import fnmatchcase
from hashlib import file_digest, sha256
import importlib.util
from io import StringIO
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
from urllib.parse import urlsplit
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]
from release_discovery_proof_tests import DiscoveryCases, modern_claims
import release_manifest
from release_proof_fixture import Authority, REPOSITORY as FIXTURE_REPOSITORY, canonical, trusted_root
from release_verify import COSIGN_SHA256, pinned_cosign
from update_feed_fixture import Response, helper_call, listing, recorder


legacy = runpy.run_path(str(SCRIPTS / "test-signed-install.py"))
generations = runpy.run_path(str(SCRIPTS / "test-release-generations.py"))
NixInputTests = runpy.run_path(str(SCRIPTS / "test-nix-inputs.py"))["NixInputTests"]
TAG = "v1.2.3"
NEXT_TAG = "v1.2.4"
COMMIT = "a" * 40
NEXT_COMMIT = "b" * 40
MIGRATION_BUILD = "4b761e811b7e2ba21ee7cc936a764c3a393b465d"
HISTORICAL_CASE = "test_migrate_exact_v1_tarball_with_independent_proof"
ARCH = "x86_64"
PROFILE = json.loads((SCRIPTS / "fixtures/release-proof-policy.json").read_bytes())
STAGE_HOOK = '''
original_stage = payload.stage_payload

def stage_payload(*args, **kwargs):
    Path(os.environ["REX_TEST_STAGE"]).touch()
    return original_stage(*args, **kwargs)

payload.stage_payload = stage_payload
if os.environ.get("REX_TEST_EXPIRE"):
    real_datetime = verify.datetime

    class ExpiredClock:
        @staticmethod
        def now(tz):
            return real_datetime(2040, 1, 1, tzinfo=tz)

    verify.datetime = ExpiredClock
'''


class ReleaseProofFixture:
    build_fixture_clients = True

    @classmethod
    def setUpClass(cls):
        cosign = shutil.which("cosign")
        if not cosign:
            raise RuntimeError("Put the pinned Cosign on PATH before running the release proof tests.")
        cls.cosign = Path(cosign).resolve()
        cls.scratch = Path(cls.enterClassContext(tempfile.TemporaryDirectory(
            prefix="proof-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        cls.old = Authority(cls.scratch / "old-ca")
        cls.new = Authority(cls.scratch / "new-ca")
        if not cls.build_fixture_clients:
            return
        cls.clients = {}
        source = generations["CLIENT"].replace("#include <stdio.h>", "#include <stdio.h>\n#include <stdlib.h>")
        source = source.replace('printf("%s %s', '''const char *marker = getenv("REX_TEST_VERSION");
        if (marker) fclose(fopen(marker, "a"));
        printf("%s %s''')
        cls.client_source = source
        for tag, commit in ((TAG, COMMIT), (NEXT_TAG, NEXT_COMMIT)):
            cls.clients[tag] = cls.client(cls.scratch / tag, tag, commit)

    @classmethod
    def client(cls, executable, tag, commit):
        subprocess.run(["cc", "-x", "c", "-", f'-DVERSION="{tag[1:]}"', f'-DCOMMIT="{commit}"',
                        "-DFAIL=0", "-o", executable], input=cls.client_source, text=True, check=True)
        return executable.read_bytes()

    def setUp(self):
        self.fixture = legacy["SignedInstallTests"]()
        self.addCleanup(self.fixture.doCleanups)
        # Reuse the local curl fixture and an otherwise clean install profile.
        self.fixture.setUp()
        self.f = self.fixture
        self.env = self.f.env
        self.stage = self.f.root / "stage-called"
        self.version_probe = self.f.root / "version-called"
        self.env.update({"REX_TEST_STAGE": str(self.stage), "REX_TEST_VERSION": str(self.version_probe)})
        (self.f.tools / "cosign").symlink_to(self.cosign)
        curl = self.f.tools / "curl"
        curl.write_text(curl.read_text().replace(legacy["RELEASES"], "https://release.example.invalid/download"))

    def policy(self, *authorities, **changes):
        root = self.f.root / "trusted-root.json"
        root.write_bytes(trusted_root(*(authorities or (self.old,))))
        policy = self.f.root / "policy.json"
        policy.write_bytes(canonical(dict(PROFILE, trusted_root_sha256=sha256(root.read_bytes()).hexdigest(), **changes)))
        return policy, root

    def render(self, policy, root, name="sigstore.sh", *, enroll=False, discovery=None, status_helper=None,
               scripts=SCRIPTS, migration=None):
        output = self.f.root / name
        flags = ["--enroll-test-tarball"] if enroll else []
        if discovery is not None:
            discovery_policy, discovery_root = self.f.root / "discovery.json", self.f.root / "discovery-root.json"
            discovery_policy.write_bytes(discovery.policy)
            discovery_root.write_bytes(discovery.trusted_root)
            flags.extend(["--discovery-policy", discovery_policy, "--discovery-trusted-root", discovery_root,
                          "--approved-discovery-sha256", discovery.approved_policy_sha256])
        if status_helper is not None:
            flags.extend(["--test-status-helper", status_helper])
        if migration:
            flags.extend(["--migration-helper", migration[0], "--migration-rescue", migration[1]])
        result = subprocess.run([sys.executable, "-I", "-B", scripts / "make-release-installer.py", *flags,
                                 "--sigstore-policy", policy, "--trusted-root", root, output],
                                env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        script = output.read_text()
        marker = "\n\nRELEASES = "
        self.assertEqual(script.count(marker), 1)
        output.write_text(script.replace(marker, "\n" + STAGE_HOOK + marker))
        return output

    def release(self, *, tag=TAG, arch=ARCH, authority=None, changes=None, name=None, raw=None,
                certificate_tag=None, change_payload=None, commit=None, archive_source=None, min_glibc="2.17",
                rpm_sha256=None, tar_only=False, **claims):
        version = tag[1:]
        basename = f"rex-ox-{version}-linux-{arch}"
        archive = self.f.release / f"{basename}.tar.gz"
        if archive_source is None:
            files = legacy["PAYLOAD_FIXTURE"](arch)
            if arch == ARCH:
                for client in ("rex-gui", "rex-tui"):
                    files[f"bin/{client}"] = (0o755, self.clients[tag])
            if change_payload is not None:
                change_payload(files)
            generations["write_asset"](archive, basename, files)
        else:
            shutil.copyfile(archive_source, archive)
        with archive.open("rb") as stream:
            digest = file_digest(stream, "sha256").hexdigest()
        assets = [{"kind": "tar", "name": name or archive.name, "sha256": digest,
                   "min_glibc": min_glibc}]
        if not tar_only:
            assets.append({"kind": "rpm", "name": f"rex-ox-{version}-1.{arch}.rpm", "sha256": rpm_sha256 or "c" * 64,
                           "min_glibc": min_glibc})
        commit = commit or PROFILE["tags"][tag]
        doc = {"schema": 1, "product": "rex-ox", "version": version, "commit": commit, "arch": arch, "assets": assets}
        data = raw or canonical(dict(doc, **(changes or {}))) + b"\n"
        manifest = self.f.release / f"{basename}.manifest-v1.json"
        bundle = self.sign_manifest(manifest, data, tag=certificate_tag or tag, authority=authority,
                                    **({"commit": commit} | claims))
        return manifest, bundle, archive

    def sign_manifest(self, manifest, data, *, tag=TAG, authority=None, **claims):
        manifest.write_bytes(data)
        bundle = manifest.with_suffix(".json.sigstore.json")
        bundle.write_bytes(canonical((authority or self.old).bundle(data, tag, **claims)))
        return bundle

    def run_install(self, installer, *args, tag=TAG):
        self.stage.unlink(missing_ok=True)
        self.version_probe.unlink(missing_ok=True)
        self.env["REX_TEST_TAG"] = tag
        return self.f.run_installer(*args, installer=installer)

    def reject(self, installer, message, *requests, tag=TAG):
        self.f.data.mkdir(parents=True, exist_ok=True)
        (self.f.data / "user-data").write_bytes(b"existing data")
        before = self.f.tree()
        result = self.run_install(installer, "--update", tag, tag=tag)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertFalse(self.stage.exists())
        self.assertFalse(self.version_probe.exists())
        self.assertEqual(self.f.tree(), before)
        self.assertEqual(self.f.requests(), [f"{tag} {name}" for name in requests])
        self.assertEqual(list(self.f.root.glob("rex-ox-cosign-*")), [])


class ReleaseProofTests(ReleaseProofFixture, DiscoveryCases, unittest.TestCase):
    def production_script(self, *, day=date(2026, 12, 1)):
        installer = self.f.root / "public.sh"
        source = (SCRIPTS / "install-release.sh").read_bytes()
        installer.write_bytes(source.replace(b'\nif __name__ == "__main__":', f'''
class FixtureClock:
    @staticmethod
    def now(tz):
        from datetime import datetime
        return datetime({day.year}, {day.month}, {day.day}, tzinfo=tz)

verify.datetime = FixtureClock

if __name__ == "__main__":'''.encode("ascii")))
        subprocess.run(["sh", "-n", installer], check=True)
        return installer

    def load_production_script(self, script):
        load = runpy.run_path(SCRIPTS / "release/test-rehearsal-bootstrap.py")["load_installer"]
        with patch.dict(sys.modules):
            return load(script.read_bytes())

    @contextmanager
    def fixture_verification(self, installer):
        policy, root = (path.read_bytes() for path in self.policy())
        fixture = installer.verify.sigstore_policy(policy, root)
        self.assertEqual((fixture["profile"], fixture["repository"]), ("test", FIXTURE_REPOSITORY))
        original_verify = installer.verify.verify_sigstore_bytes

        def authenticate(data, proof, _policy, trusted_root, cosign, **expected):
            return original_verify(data, proof, fixture, trusted_root, cosign, **expected)

        # Only the test harness has a fixture trust policy and local file transport.
        fixture_env = self.env | {"PATH": f"{self.f.tools}:{os.environ['PATH']}"}
        with patch.dict(os.environ, fixture_env, clear=True), patch.object(installer, "ROOT", root), \
                patch.object(installer.verify, "verify_sigstore_bytes", authenticate):
            yield

    def test_public_installer_refuses_install_and_verification_at_cutoff(self):
        installer = self.production_script(day=date(2027, 6, 1))
        (self.f.tools / "cosign").unlink()
        for args in ((TAG,), ("--verify-only", TAG, self.f.root, "tar")):
            with self.subTest(args=args):
                result = self.run_install(installer, *args)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("expired on 2027-06-01 UTC", result.stderr)
                self.assertFalse(self.f.bin.exists())
                self.assertFalse(self.f.data.exists())
                self.assertEqual(self.f.requests(), [])

    def test_public_installer_refuses_untrusted_proofs_and_verifier_offline(self):
        from release_verify import BUNDLE_ERROR, PRODUCTION_REPOSITORY, PRODUCTION_WORKFLOW, production_commit

        installer = self.production_script()
        directory = self.f.root / "downloads"
        directory.mkdir()
        metadata, proof, package = self.release()
        for path in (metadata, proof, package):
            shutil.copyfile(path, directory / path.name)
        bundle = directory / proof.name
        args = ["--verify-only", TAG, directory, "tar"]

        def rejects(message):
            result = self.run_install(installer, *args)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(message, result.stderr)
            self.assertFalse(self.f.bin.exists())
            self.assertFalse(self.f.data.exists())
            self.assertFalse(self.version_probe.exists())
            self.assertEqual(self.f.requests(), [])

        for path in (directory / metadata.name, bundle):
            with self.subTest(file=path.name):
                path.chmod(0o664)
                rejects(f"Unsafe download file: {path.name}")
                path.chmod(0o644)
        local_metadata = directory / metadata.name
        local_metadata.unlink()
        local_metadata.symlink_to(metadata)
        rejects("Use a regular file, not a symlink.")
        local_metadata.unlink()
        shutil.copyfile(metadata, local_metadata)

        # Reach the package check with an authenticated fixture manifest.
        module = self.load_production_script(installer)
        archive = directory / package.name
        archive.chmod(0o664)
        with self.fixture_verification(module), self.assertRaisesRegex(ValueError, "Unsafe download file"):
            module.main(args)
        archive.chmod(0o644)

        rejects(BUNDLE_ERROR)
        for repo, tag in ((FIXTURE_REPOSITORY, TAG), (PRODUCTION_REPOSITORY, "rehearsal-linux-7"),
                          (PRODUCTION_REPOSITORY, TAG)):
            claims = modern_claims() | {12: f"ASN1:UTF8String:https://github.com/{repo}",
                                        13: f"ASN1:UTF8String:{COMMIT}", 14: f"ASN1:UTF8String:refs/tags/{tag}"}
            raw = canonical(self.old.bundle(metadata.read_bytes(), tag, repo=repo, workflow=PRODUCTION_WORKFLOW,
                                            commit=COMMIT, fulcio_claims=claims))
            if repo != PRODUCTION_REPOSITORY or tag != TAG:
                with self.assertRaisesRegex(ValueError, BUNDLE_ERROR):
                    production_commit(raw, TAG)
            else:
                # The expected commit can be read from the leaf, but only Cosign can accept its proof.
                self.assertEqual(production_commit(raw, TAG), COMMIT)
                for oid, value in ((15, "1486766548"), (17, "6979794"), (11, "self-hosted")):
                    with self.subTest(oid=oid), self.assertRaisesRegex(ValueError, BUNDLE_ERROR):
                        production_commit(canonical(self.old.bundle(metadata.read_bytes(), TAG, repo=repo,
                                                                     workflow=PRODUCTION_WORKFLOW, commit=COMMIT,
                                                                     fulcio_claims=claims | {oid: f"ASN1:UTF8String:{value}"})), TAG)
            bundle.write_bytes(raw)
            rejects(BUNDLE_ERROR)
        bundle.write_bytes(b"not a bundle")
        rejects(BUNDLE_ERROR)
        bundle.unlink()
        rejects(proof.name)
        verifier = self.f.tools / "cosign"
        verifier.unlink()
        verifier.write_text('#!/bin/sh\ntouch "$REX_TEST_VERSION"\nexit 0\n')
        verifier.chmod(0o700)
        rejects("needs Cosign")

    def test_first_install_transaction_with_offline_fixture_authority(self):
        from types import SimpleNamespace

        script = self.production_script()
        installer = self.load_production_script(script)
        requests = []

        def fetch(directory, tag, name, limit, _description):
            self.assertEqual(tag, TAG)
            requests.append(name)
            destination = directory / name
            shutil.copyfile(self.f.release / name, destination)
            self.assertLessEqual(destination.stat().st_size, limit)
            return destination

        fake_owner = SimpleNamespace(owner=lambda _: None, require_unowned=lambda _: None)
        with self.fixture_verification(installer), patch.object(installer, "download", fetch), \
                patch.object(installer.status, "PackageQueries", return_value=fake_owner):
            metadata, bundle, archive = self.release(min_glibc="99.0")
            with self.assertRaisesRegex(ValueError, "needs glibc 99.0"):
                installer.main([TAG])
            self.assertEqual(requests, [metadata.name, bundle.name])
            self.assertFalse(self.f.bin.exists())
            self.assertFalse(self.version_probe.exists())
            requests.clear()
            metadata, bundle, archive = self.release()
            original_archive = archive.read_bytes()
            archive.write_bytes(original_archive + b"changed")
            with self.assertRaisesRegex(ValueError, "digest does not match"):
                installer.main([TAG])
            self.assertEqual(requests, [metadata.name, bundle.name, archive.name])
            self.assertFalse(self.f.bin.exists())
            self.assertFalse(self.version_probe.exists())
            archive.write_bytes(original_archive)
            requests.clear()
            with patch.object(installer.generations.Install, "recover", side_effect=OSError("stopped before selection")):
                with self.assertRaisesRegex(OSError, "stopped before selection"):
                    installer.main([TAG])
            self.assertEqual(requests, [metadata.name, bundle.name, archive.name])
            self.assertTrue(self.version_probe.exists())
            self.assertFalse((self.f.bin / "rex-gui").exists())

        tools = self.f.root / "offline-tools"
        tools.mkdir()
        (tools / "python3").symlink_to(sys.executable)
        env = self.env | {"PATH": str(tools)}
        subprocess.run(["/bin/sh", script, "--recover"], check=True, env=env)
        report = subprocess.check_output(["/bin/sh", script, "--status"], env=env, text=True)
        self.assertIn(f"Selected release: {TAG}", report)
        self.assertTrue((self.f.bin / "rex-gui").is_symlink())
        self.assertTrue((self.f.data / "doc/rex-ox/THIRD-PARTY-NOTICES.txt").is_file())
        self.assertTrue((self.f.data / "licenses/rex-ox/LICENSE").is_file())

        requests.clear()
        with self.fixture_verification(installer), patch.object(installer, "download", fetch), \
                patch.object(installer.status, "PackageQueries", return_value=fake_owner):
            with self.assertRaisesRegex(ValueError, "already contain a release store"):
                installer.main([TAG])
            self.assertEqual(requests, [])
            bin_dir = self.f.root / "fresh bin"
            bin_dir.mkdir()
            stray = bin_dir / "rex-gui"
            stray.write_text("Existing file")
            with patch.dict(os.environ, REX_OX_BIN=str(bin_dir), XDG_DATA_HOME=str(self.f.root / "fresh data")):
                with self.assertRaisesRegex(ValueError, "already contain Rex Ox files"):
                    installer.main([TAG])
                self.assertEqual(requests, [])
                self.assertEqual(stray.read_text(), "Existing file")
                stray.unlink()
                with redirect_stdout(StringIO()) as output:
                    installer.main([TAG])
            summary, *notes = output.getvalue().splitlines()
            self.assertEqual(summary, f"Installed Rex Ox {TAG[1:]}. Open rex-gui, rex-tui, or Rex Ox in your desktop launcher.")
            self.assertTrue(all(line.startswith("note:") for line in notes), output.getvalue())
            self.assertEqual(requests, [metadata.name, bundle.name, archive.name])

    def test_install_with_expired_leaf_and_trusted_signing_time(self):
        installer = self.render(*self.policy())
        manifest, bundle, archive = self.release()
        result = self.run_install(installer, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        self.assertTrue(self.stage.exists())
        self.assertFalse(self.version_probe.exists())
        self.assertEqual((self.f.bin / "rex-tui").read_bytes(), self.clients[TAG])

    def test_enroll_exact_tag_then_use_rescue_without_trust_inputs(self):
        policy, root = self.policy()
        installer = self.render(policy, root, enroll=True)
        manifest, bundle, archive = self.release(issuer="https://issuer.example.invalid")
        result = self.run_install(installer, TAG)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("proof could not be verified", result.stderr)
        store = self.f.bin / generations["STORE"]
        self.assertFalse(store.exists())
        self.release()
        result = self.run_install(installer, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.stage.exists() and self.version_probe.exists())
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        record = json.loads((store / "enrollment-v1.json").read_bytes())
        self.assertEqual(record["initial"]["manifest_sha256"], sha256(manifest.read_bytes()).hexdigest())
        self.assertEqual(record["initial"]["tarball_sha256"], sha256(archive.read_bytes()).hexdigest())
        self.assertEqual(record["initial"]["commit"], COMMIT)
        for path in (policy, root, installer, manifest, bundle, archive, self.f.tools / "cosign", self.f.tools / "curl"):
            path.unlink()
        result = subprocess.run([store / "recovery-v1.sh", "--status"], cwd=self.f.root, capture_output=True,
                                text=True, env={"HOME": str(self.f.home), "TMPDIR": "/dev/null", "PATH": str(self.f.tools)})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Selected release: {TAG}", result.stdout.splitlines())
        self.assertIn(f"Selected archive SHA-256: {record['initial']['tarball_sha256']}", result.stdout.splitlines())
        self.assertIn(f"Updates must be newer than: {TAG}", result.stdout.splitlines())

    def test_migrate_exact_v1_tarball_with_independent_proof(self):
        import release_ownership as ownership
        import release_update_feed as feed

        # Render from the signed fixture client's source revision, not the
        # checkout that is migrating it. Keep the configured program in its ELF.
        historical = self.f.root / "historical"
        historical.mkdir()
        with tarfile.open(Path(os.environ["TMPDIR"]) / "migration-sources.tar") as archive:
            archive.extractall(historical, filter="data")
        old_scripts = historical / "scripts"
        old_helper, old_rescue = historical / "helper.py", historical / "rescue.sh"
        with old_helper.open("xb") as output:
            subprocess.run([sys.executable, "-I", "-B", old_scripts / "release_status_bundle.py"],
                           stdout=output, check=True)
        subprocess.run([sys.executable, "-I", "-B", old_scripts / "recovery_release.py", old_rescue], check=True)
        policy, root = self.policy(tags={TAG: MIGRATION_BUILD, NEXT_TAG: NEXT_COMMIT})
        trust = self.discovery_trust()
        configured = self.f.root / "old-status.py"
        self.render(policy, root, name="old-test.sh", enroll=True, discovery=trust, status_helper=configured,
                    scripts=old_scripts)
        expected_helper = configured.read_bytes()
        legacy = self.render(policy, root, name="v1.sh", scripts=old_scripts)
        new_helper = self.f.root / "new-status.py"
        installer = self.render(policy, root, enroll=True, discovery=trust, migration=(old_helper, old_rescue),
                                status_helper=new_helper)
        unconfigured = self.render(policy, root, name="no-migration.sh", enroll=True, discovery=trust)
        self.clients = {**self.clients, TAG: self.client(self.f.root / "old-client", TAG, MIGRATION_BUILD)}
        new_program = new_helper.read_bytes()

        manifest, bundle, archive = self.release(commit=MIGRATION_BUILD)
        result = self.run_install(legacy, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        before = self.f.tree()
        result = self.run_install(installer, "--enroll-installed", TAG)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("does not have a reviewed update helper", result.stderr)
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        self.assertFalse(self.version_probe.exists())
        self.assertEqual(self.f.tree(), before)

        self.f.bin = self.f.home / "eligible bin"
        self.f.data = self.f.home / "eligible data"
        self.env.update(REX_OX_BIN=str(self.f.bin), XDG_DATA_HOME=str(self.f.data))

        def embed_helper(files):
            files["bin/rex-gui"] = (0o755, self.clients[TAG] + expected_helper)

        manifest, bundle, archive = self.release(commit=MIGRATION_BUILD, change_payload=embed_helper)
        def embed_new_helper(files):
            files["bin/rex-gui"] = (0o755, self.clients[NEXT_TAG] + new_program)

        next_manifest, next_bundle, next_archive = self.release(tag=NEXT_TAG, fulcio_claims=modern_claims(),
                                                               change_payload=embed_new_helper)
        result = self.run_install(legacy, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.version_probe.exists())
        paths = ownership.destinations("tarball", self.f.bin, self.f.data)
        original = {name: path.read_bytes() for name, path in paths.items()}
        before = self.f.tree()
        for script, requested, expected in (
                (unconfigured, TAG, "does not have a reviewed update helper"),
                (installer, NEXT_TAG, "v1 receipts do not match the authenticated archive")):
            with self.subTest(requested=requested):
                result = self.run_install(script, "--enroll-installed", requested, tag=requested)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn(expected, result.stderr)
                self.assertIn("empty bin and data roots", result.stderr)
                self.assertFalse(self.version_probe.exists())
                self.assertEqual(self.f.tree(), before)
        self.assertEqual(self.f.requests(), [f"{NEXT_TAG} {path.name}" for path in (next_manifest, next_bundle, next_archive)])
        bundle_bytes = bundle.read_bytes()
        bundle.write_bytes(b"{}")
        result = self.run_install(installer, "--enroll-installed", TAG)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("proof could not be verified", result.stderr)
        self.f.assert_requests(manifest.name, bundle.name)
        self.assertFalse(self.stage.exists() or self.version_probe.exists())
        self.assertEqual(self.f.tree(), before)
        bundle.write_bytes(bundle_bytes)

        archive_bytes = archive.read_bytes()
        archive.write_bytes(b"not the original archive")
        result = self.run_install(installer, "--enroll-installed", TAG)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("does not match the signed release", result.stderr)
        self.assertFalse(self.version_probe.exists())
        self.assertEqual(self.f.tree(), before)
        archive.write_bytes(archive_bytes)

        interrupted = self.f.root / "interrupt.sh"
        marker = '\n\nRELEASES = '
        hook = '''
original_publish = enrollment.publish

def publish(install, name, *args):
    if name == enrollment.RESCUE:
        import signal
        os.kill(os.getpid(), signal.SIGKILL)
    return original_publish(install, name, *args)

enrollment.publish = publish
'''
        interrupted.write_text(installer.read_text().replace(marker, "\n" + hook + marker))
        result = self.run_install(interrupted, "--enroll-installed", TAG)
        self.assertEqual(result.returncode, 128 + signal.SIGKILL, result.stderr)
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        self.assertTrue(self.version_probe.exists())
        store = self.f.bin / generations["STORE"]
        rescue = store / "recovery-v1.sh"
        self.assertFalse(rescue.exists())
        self.assertFalse((store / "enrollment-v1.json").exists())
        self.assertEqual({name: path.read_bytes() for name, path in paths.items()}, original)
        with paths["bin/rex-gui"].open("rb") as image:
            self.assertFalse(helper_call(expected_helper, image)["capabilities"]["update"])

        offline = {"HOME": str(self.f.home), "TMPDIR": "/dev/null", "PATH": str(self.f.tools)}

        def installer_offline(action):
            result = subprocess.run(["/bin/sh", installer, action], cwd=self.f.root, capture_output=True, text=True,
                                    env=offline | {"REX_OX_BIN": str(self.f.bin), "XDG_DATA_HOME": str(self.f.data)},
                                    timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout.splitlines()

        installer_offline("--recover")
        self.assertIn(f"Selected release: {TAG}", installer_offline("--status"))
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        record = json.loads((store / "enrollment-v1.json").read_bytes())
        initial = record["initial"]
        self.assertEqual((initial["tag"], initial["commit"], initial["manifest_sha256"], initial["tarball_sha256"]),
                         (TAG, MIGRATION_BUILD, sha256(manifest.read_bytes()).hexdigest(),
                          sha256(archive_bytes).hexdigest()))
        self.assertTrue(all(path.is_symlink() for path in paths.values()))
        self.assertEqual({name: path.read_bytes() for name, path in paths.items()}, original)
        pin = old_rescue.read_bytes()
        rescue_stat = rescue.stat()
        self.assertEqual(rescue.read_bytes(), pin)
        self.assertEqual(record["recovery"]["sha256"], sha256(pin).hexdigest())

        def offline_call(action):
            result = subprocess.run([rescue, action], cwd=self.f.root, capture_output=True, text=True,
                                    env=offline, timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout

        # The immutable historical rescue uses its original status vocabulary.
        self.assertIn(f"Fixture enrollment: {TAG}", offline_call("--status"))
        self.assertIn("no earlier release", offline_call("--rollback"))
        with recorder() as server, paths["bin/rex-gui"].open("rb") as image:
            program = image.read()[-len(expected_helper):]
            self.assertEqual(program, expected_helper)
            search = str(self.f.tools)
            report = helper_call(program, image, search_path=search)
            self.assertTrue(report["capabilities"]["update"], report)
            self.assertEqual(report["recovery"], "verified")
            transport = server.embed_transport(program)
            server.routes[("api.github.com", urlsplit(feed.LATEST).path)] = listing(
                NEXT_TAG, [next_manifest.name, next_bundle.name, next_archive.name])
            for path in (next_manifest, next_bundle, next_archive):
                server.routes[("github.com", f"/{feed.REPOSITORY}/releases/download/{NEXT_TAG}/{path.name}")] = (
                    Response(body=path.read_bytes()))
            identity = report["identity"]
            check = helper_call(transport, image, identity, search_path=search)
            self.assertEqual(check["result"]["kind"], "available", check)
            request = {"identity": identity, "offer": check["result"]["offer"],
                       "expires_ns": time.monotonic_ns() + 60_000_000_000}
            update = helper_call(transport, image, search_path=search, apply=request, home=self.f.home)
            self.assertEqual(update["kind"], "installed", update)
            with paths["bin/rex-gui"].open("rb") as newer_image:
                binary = newer_image.read()
                self.assertEqual(binary, self.clients[NEXT_TAG] + new_program)
                newer = helper_call(binary[-len(new_program):], newer_image, search_path=search)
                self.assertEqual(newer["reason"], "unconfirmed_generation", newer)
                self.assertEqual(newer["recovery"], "verified")
            self.assertIn("Open both clients", offline_call("--status"))
            self.assertIn(f"Selected release: {NEXT_TAG}", installer_offline("--status"))
            offline_call("--rollback")
            status_lines = installer_offline("--status")
            self.assertIn(f"Selected release: {TAG}", status_lines)
            self.assertIn(f"Updates must be newer than: {NEXT_TAG}", status_lines)
            self.assertTrue(os.path.samestat(rescue_stat, rescue.stat()))
            self.assertEqual(rescue.read_bytes(), pin)
            self.assertEqual({name: path.read_bytes() for name, path in paths.items()}, original)
            report = helper_call(program, image, search_path=search)
            self.assertTrue(report["capabilities"]["update"], report)
            identity = report["identity"]
            self.assertEqual(identity["selected_object"], initial["object"])
            self.assertEqual(identity["effective_floor"]["archive_sha256"], sha256(next_archive.read_bytes()).hexdigest())
            check = helper_call(transport, image, identity, search_path=search)
            self.assertEqual(check["result"]["kind"], "replay", check)

        for path in (policy, root, installer, manifest, bundle, archive, self.f.tools / "cosign", self.f.tools / "curl"):
            path.unlink()
        self.assertIn(f"Fixture enrollment: {TAG}", offline_call("--status"))

    def test_bound_install_checks_authentic_unlisted_release_without_archive(self):
        import release_install_status as status
        from release_discovery_trust import PRODUCTION_DISCOVERY_TRUST

        policy, root = self.policy(tags={TAG: COMMIT})
        discovery = self.discovery_trust()
        installer = self.render(policy, root, enroll=True, discovery=discovery)
        self.release()
        result = self.run_install(installer, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        data, proof = self.make_discovery_release()
        (self.f.release / f"rex-ox-{NEXT_TAG[1:]}-linux-{ARCH}.tar.gz").unlink()
        newer = self.discover(data, proof, trust=discovery)
        requests, before = self.f.requests(), self.f.tree()
        inputs = {"bootstrap_policy_sha256": sha256(policy.read_bytes()).hexdigest(), "discovery_trust": discovery}
        with patch.dict(os.environ, self.env, clear=True), patch.object(status, "PACKAGE_DATABASES", {}), \
                patch.object(status, "PACKAGE_TOOL_PATH", str(self.f.tools)), \
                (self.f.bin / "rex-gui").open("rb") as image:
            fd = image.fileno()
            report = status.inspect(fd, **inputs)
            self.assertTrue(report["capabilities"]["update"], report)
            self.assertEqual(report["identity"], status.check_discovered_release(fd, newer, **inputs))
            self.assertFalse(status.inspect(fd, bootstrap_policy_sha256=inputs["bootstrap_policy_sha256"],
                                            discovery_trust=PRODUCTION_DISCOVERY_TRUST)["capabilities"]["update"])
        self.assertEqual(self.f.requests(), requests)
        self.assertEqual(self.f.tree(), before)

    def test_selector_change_during_offline_verification_discards_current_and_available(self):
        import release_discovery_trust as discovery
        import release_install_status as status
        import release_update_feed as feed
        from release_discovery_proof_tests import modern_claims

        policy, root = self.policy(tags={TAG: COMMIT})
        trust = self.discovery_trust()
        installer = self.render(policy, root, enroll=True, discovery=trust)
        claims = modern_claims() | {13: "ASN1:UTF8String:" + COMMIT,
                                   14: f"ASN1:UTF8String:refs/tags/{TAG}"}
        manifest, proof, archive = self.release(fulcio_claims=claims)
        installed = self.run_install(installer, TAG)
        self.assertEqual(installed.returncode, 0, installed.stderr)
        inputs = {"bootstrap_policy_sha256": sha256(policy.read_bytes()).hexdigest(), "discovery_trust": trust}
        selector = self.f.bin / generations["STORE"] / "current"
        verify_signature = discovery._verify_blob_signature
        cases = [("current", (TAG, manifest.read_bytes(), proof.read_bytes()))]
        archive.unlink()
        manifest, proof, archive = self.release(tag=NEXT_TAG, fulcio_claims=modern_claims())
        archive.unlink()
        cases.append(("available", (NEXT_TAG, manifest.read_bytes(), proof.read_bytes())))

        with patch.dict(os.environ, self.env, clear=True), patch.object(status, "PACKAGE_DATABASES", {}), \
                patch.object(status, "PACKAGE_TOOL_PATH", str(self.f.tools)), \
                (self.f.bin / "rex-gui").open("rb") as image:
            for kind, metadata in cases:
                with self.subTest(result=kind):
                    prior = status.inspect(image.fileno(), **inputs)
                    self.assertTrue(prior["capabilities"]["update"], prior)
                    before = self.f.tree()
                    with patch.object(feed.Feed, "metadata", return_value=metadata):
                        control = feed.check(image.fileno(), prior["identity"], **inputs)
                        self.assertEqual(control["result"]["kind"], kind, control)

                        def switch_during_signature_verification(*args, **kwargs):
                            # Keep the selected payload eligible so only the final
                            # identity guard can discard this verified result.
                            replacement = selector.with_name("next-selector")
                            replacement.symlink_to(selector.readlink())
                            replacement.replace(selector)
                            return verify_signature(*args, **kwargs)

                        with patch.object(discovery, "_verify_blob_signature",
                                          side_effect=switch_during_signature_verification) as verify, \
                                patch.object(feed, "_glibc_compatible", wraps=feed._glibc_compatible) as compatible:
                            retained = []
                            reply = feed.check(image.fileno(), prior["identity"],
                                               retain_for_publication=retained.append, **inputs)
                            verify.assert_called_once()
                            # Reaching compatibility proves real offline verification succeeded.
                            compatible.assert_called_once_with("2.17")

                    self.assertEqual(reply["result"], {"kind": "changed"}, reply)
                    self.assertEqual(retained, [])
                    latest = reply["status"]
                    self.assertTrue(latest["capabilities"]["update"], latest)
                    old_selector = prior["identity"]["selector"]
                    new_selector = latest["identity"]["selector"]
                    self.assertNotEqual(new_selector["inode"], old_selector["inode"])
                    self.assertEqual(new_selector["inode"], selector.lstat().st_ino)
                    self.assertEqual(new_selector["view"], old_selector["view"])
                    self.assertEqual(latest["identity"], prior["identity"] | {"selector": new_selector})
                    self.assertEqual(self.f.tree(), before)

    def test_rendered_status_builds_do_not_take_authority_from_the_launch_environment(self):
        policy, root = self.policy(tags={TAG: COMMIT})
        helper = self.f.root / "fixture-status.py"
        installer = self.render(policy, root, enroll=True, discovery=self.discovery_trust(), status_helper=helper)
        manifest, proof, archive = self.release()
        result = self.run_install(installer, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.f.assert_requests(manifest.name, proof.name, archive.name)
        (self.f.tools / "rex-gui").write_text("decoy")
        (self.f.tools / "rex-gui").chmod(0o700)
        renderer = SCRIPTS / "release_status_bundle.py"
        production = subprocess.check_output([sys.executable, "-I", "-B", renderer])
        env = {"HOME": "/", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C",
               "REX_OX_STATUS_LAUNCH_PATH": str(self.f.tools), "REX_OX_TEST_STATUS_HELPER": str(helper),
               "REX_OX_SIGSTORE_POLICY": str(policy), "REX_OX_DISCOVERY_POLICY": str(self.f.root / "discovery.json"),
               "PYTHONPATH": str(self.f.tools), "XDG_DATA_HOME": str(self.f.root / "decoy data")}
        requests, tree = self.f.requests(), self.f.tree()
        with (self.f.bin / "rex-gui").open("rb") as image:
            fd = image.fileno()
            args = [sys.executable, "-I", "-B", "-", "--exe-fd", str(fd)]
            def inspect(code):
                # This test compares baked-in trust with launch overrides. Host
                # package tools and databases must not decide that outcome.
                entry = b'sys.modules["release_install_status"].embedded_main'
                fixture = (b'status = sys.modules["release_install_status"]\n'
                           b'status.PACKAGE_DATABASES = {}\n'
                           b'status.PACKAGE_TOOL_PATH = ""\n')
                self.assertEqual(code.count(entry), 1)
                code = code.replace(entry, fixture + entry)
                return json.loads(subprocess.check_output(args, input=code, pass_fds=(fd,), env=env, timeout=12))

            proved = inspect(helper.read_bytes())
            refused = inspect(production)
            self.assertEqual(refused["reason"], "discovery_not_approved", refused)
            self.assertFalse(refused["capabilities"]["update"])
            self.assertEqual(refused["identity"], proved["identity"])
            self.assertTrue(proved["capabilities"]["update"], proved)
            self.assertEqual(proved["recovery"], "verified")
            self.assertTrue(proved["path_shadowed"])
            self.assertEqual(proved["running_version"], TAG[1:])
            self.assertEqual(proved["selected_version"], TAG[1:])
            stat = os.fstat(fd)
            identity = proved["identity"]
            self.assertEqual(identity["running"], {"device": stat.st_dev, "inode": stat.st_ino})
            self.assertEqual(identity["object"], identity["selected_object"])
            self.assertEqual(identity["effective_floor"], {
                "version": TAG[1:], "commit": COMMIT, "arch": ARCH,
                "manifest_sha256": sha256(manifest.read_bytes()).hexdigest(),
                "archive_sha256": sha256(archive.read_bytes()).hexdigest(),
            })
            wrong_cli = subprocess.run([*args, "--test-status-helper", helper], input=production, pass_fds=(fd,),
                                       env=env, capture_output=True, timeout=12)
            self.assertNotEqual(wrong_cli.returncode, 0)
            self.assertFalse(wrong_cli.stdout)
        self.assertEqual(self.f.requests(), requests)
        self.assertEqual(self.f.tree(), tree)

    def test_install_uses_checked_cosign_after_path_replacement(self):
        installer = self.render(*self.policy())
        manifest, bundle, archive = self.release()
        cosign = self.f.tools / "cosign"
        cosign.unlink()
        shutil.copyfile(self.cosign, cosign)
        cosign.chmod(0o700)
        replacement = self.f.tools / "replacement"
        replacement.write_bytes(b"not executable")
        curl = self.f.tools / "curl"
        download = curl.rename(curl.with_name("fixture-curl"))
        # Replace the resolved path on the first download, after the pin check.
        self.f.stub("curl", f'''if [ -f "{replacement}" ]; then
    {shutil.which("mv")} -- "{replacement}" "{cosign}"
fi
exec "{download}" "$@"
''')
        result = self.run_install(installer, TAG)
        self.assertEqual(cosign.read_bytes(), b"not executable")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(self.f.root.glob("rex-ox-cosign-*")), [])
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        self.assertTrue(self.stage.exists())
        self.assertEqual((self.f.bin / "rex-tui").read_bytes(), self.clients[TAG])

    def test_legacy_aarch64_tar_only_manifest_and_payload_selection(self):
        tag = "v1.1.0"
        installer = self.render(*self.policy(tags={tag: COMMIT}))
        self.env["REX_TEST_ARCH"] = "aarch64"
        manifest, bundle, archive = self.release(tag=tag, arch="aarch64", commit=COMMIT, tar_only=True)
        result = self.run_install(installer, tag, tag=tag)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.f.requests(), [f"{tag} {path.name}" for path in (manifest, bundle, archive)])
        self.assertTrue(self.stage.exists())
        self.assertFalse(self.version_probe.exists())
        self.f.assert_installed(legacy["PAYLOAD_FIXTURE"]("aarch64"))

    def verify_local(self, kind, manifest, proof, asset, *trust_args, arch=ARCH):
        return subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "release_verify.py", TAG[1:], arch, kind,
                               manifest, proof, asset, *trust_args], cwd=self.f.root, env=self.env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45)

    def offline_verify(self, policy, root, manifest, bundle, archive, *, kind="tar", arch=ARCH):
        return self.verify_local(kind, manifest, bundle, archive, "--sigstore-policy", policy, "--trusted-root", root, arch=arch)

    def test_offline_asset_command(self):
        manifest, bundle, archive = self.release()
        result = self.offline_verify(*self.policy(), manifest, bundle, archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Verified {archive.name}", result.stdout)
        self.assertEqual(list(self.f.root.glob("rex-ox-cosign-*")), [])

    def test_offline_asset_command_from_sharded_log(self):
        manifest, bundle, archive = self.release(log_index=4_000_000_000)
        result = self.offline_verify(*self.policy(), manifest, bundle, archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Verified {archive.name}", result.stdout)

    def build_deb(self, asset, *, description="Synthetic package", arch="amd64"):
        package = self.f.root / "deb"
        control = package / "DEBIAN/control"
        control.parent.mkdir(parents=True, exist_ok=True)
        control.write_text(f"Package: rex-ox\nVersion: {TAG[1:]}-1\nArchitecture: {arch}\n"
                           f"Maintainer: Lab <lab@example.invalid>\nDescription: {description}\n")
        dpkg_deb = shutil.which("dpkg-deb")
        self.assertIsNotNone(dpkg_deb, "Install dpkg-deb to build the offline Debian proof fixture.")
        result = subprocess.run([dpkg_deb, "--root-owner-group", "--build", package, asset], cwd=self.f.root,
                                env=os.environ | {"SOURCE_DATE_EPOCH": "1704110400"},
                                capture_output=True, text=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr)

    def deb_release(self, archive, *, arch="amd64"):
        version = TAG[1:]
        asset = self.f.release / f"rex-ox_{version}-1_{arch}.deb"
        self.build_deb(asset, arch=arch)
        data = release_manifest.encode_deb_manifest(
            version=version, arch=arch, commit=COMMIT, tar_sha256=sha256(archive.read_bytes()).hexdigest(),
            sha256=sha256(asset.read_bytes()).hexdigest(), min_glibc="2.17")
        manifest = self.f.release / release_manifest.deb_manifest_name(version, arch)
        bundle = self.sign_manifest(manifest, data, commit=COMMIT)
        return manifest, bundle, asset

    def reject_deb(self, trust, manifest, proof, asset, message):
        result = self.offline_verify(*trust, manifest, proof, asset, kind="deb")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.stdout, "")
        self.assertIn(message, result.stderr)
        self.f.assert_requests()

    def test_offline_deb_asset_command(self):
        tar_manifest, tar_bundle, archive = self.release()
        manifest, bundle, asset = self.deb_release(archive)
        for path in (tar_manifest, tar_bundle, archive):
            path.unlink()
        result = self.offline_verify(*self.policy(), manifest, bundle, asset, kind="deb")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"Verified {asset.name}\n")
        self.f.assert_requests()
        self.assertEqual(self.f.tree(), {})

    def test_offline_aarch64_rpm_and_arm64_deb(self):
        rpm = self.f.release / f"rex-ox-{TAG[1:]}-1.aarch64.rpm"
        data = b"Synthetic AArch64 Fedora package"
        rpm.write_bytes(data)
        metadata, bundle, archive = self.release(arch="aarch64", rpm_sha256=sha256(data).hexdigest())
        deb_metadata, deb_bundle, deb = self.deb_release(archive, arch="arm64")
        trust = self.policy()
        self.assertEqual(deb_metadata.name, f"rex-ox-{TAG[1:]}-linux-arm64.deb-manifest-v1.json")
        for kind, manifest, proof, asset in (("tar", metadata, bundle, archive), ("rpm", metadata, bundle, rpm),
                                             ("deb", deb_metadata, deb_bundle, deb)):
            with self.subTest(kind=kind):
                result = self.offline_verify(*trust, manifest, proof, asset, kind=kind, arch="aarch64")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, f"Verified {asset.name}\n")
                result = self.offline_verify(*trust, manifest, proof, asset, kind=kind)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn("signed release details do not match", result.stderr)
        self.build_deb(deb, arch="arm64", description="Modified synthetic package")
        result = self.offline_verify(*trust, deb_metadata, deb_bundle, deb, kind="deb", arch="aarch64")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("asset digest does not match", result.stderr)
        self.f.assert_requests()
        self.assertEqual(self.f.tree(), {})

    def test_offline_deb_rejects_tar_proof_and_manifest(self):
        tar_manifest, tar_bundle, archive = self.release()
        manifest, bundle, asset = self.deb_release(archive)
        trust = self.policy()
        result = self.offline_verify(*trust, tar_manifest, tar_bundle, archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        bundle.write_bytes(tar_bundle.read_bytes())
        self.reject_deb(trust, manifest, bundle, asset, "proof could not be verified")
        # Use the Debian filenames so only the signed document differs.
        manifest.write_bytes(tar_manifest.read_bytes())
        self.reject_deb(trust, manifest, bundle, asset, "signed release details do not match")

    def test_offline_deb_rejects_signed_wrong_release_details(self):
        _, _, archive = self.release()
        manifest, bundle, asset = self.deb_release(archive)
        trust = self.policy()
        valid = manifest.read_bytes()
        doc = json.loads(valid)
        wrong_name = asset.with_name(f"other_{TAG[1:]}-1_amd64.deb")
        shutil.copyfile(asset, wrong_name)
        for label, old, new, candidate in (
                ("commit", COMMIT, NEXT_COMMIT, asset),
                ("tar digest format", doc["tar_sha256"], "not-a-sha256", asset),
                ("architecture", doc["arch"], "arm64", asset),
                ("asset name", asset.name, wrong_name.name, wrong_name)):
            with self.subTest(label=label):
                field = json.dumps(old).encode()
                self.assertEqual(valid.count(field), 1)
                self.sign_manifest(manifest, valid.replace(field, json.dumps(new).encode()), commit=COMMIT)
                self.reject_deb(trust, manifest, bundle, candidate, "signed release details do not match")

        for claims in ({"commit": NEXT_COMMIT}, {"source_repo": "another-fixture/rex-ox"},
                       {"source_ref": "refs/heads/main"}):
            with self.subTest(claims=claims):
                self.sign_manifest(manifest, valid, **({"commit": COMMIT} | claims))
                self.reject_deb(trust, manifest, bundle, asset, "proof could not be verified")

    def test_offline_deb_rejects_tampered_control_and_wrong_filename(self):
        _, _, archive = self.release()
        manifest, bundle, asset = self.deb_release(archive)
        trust = self.policy()
        wrong_name = asset.with_name(f"other_{TAG[1:]}-1_amd64.deb")
        shutil.copyfile(asset, wrong_name)
        self.reject_deb(trust, manifest, bundle, wrong_name, "local asset name does not match")
        self.build_deb(asset, description="Modified synthetic package")
        self.reject_deb(trust, manifest, bundle, asset, "asset digest does not match")

    def test_offline_deb_rejects_legacy_ssh_signature(self):
        tar_manifest, _, archive = self.release()
        manifest, _, asset = self.deb_release(archive)
        signers = self.f.signers("offline", self.f.old)
        self.f.sign(tar_manifest)
        result = self.verify_local("tar", tar_manifest, tar_manifest.with_suffix(".json.sig"), archive,
                                   "--allowed-signers", signers)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.f.sign(manifest)
        signature = manifest.with_suffix(".json.sig")
        self.reject_deb(self.policy(), manifest, signature, asset, "proof could not be verified")
        result = self.verify_local("deb", manifest, signature, asset, "--allowed-signers", signers)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.stdout, "")
        self.assertIn("--sigstore-policy and --trusted-root", result.stderr)
        self.f.assert_requests()

    def test_wrong_certificate_claims_or_signing_time(self):
        installer = self.render(*self.policy())
        cases = {"issuer": {"issuer": "https://issuer.example.invalid"},
                 "repo in SAN": {"repo": "another-fixture/rex-ox"},
                 "source repo": {"source_repo": "another-fixture/rex-ox"},
                 "workflow": {"workflow": ".github/workflows/preview.yml"},
                 "tag in SAN": {"certificate_tag": NEXT_TAG, "source_ref": f"refs/tags/{TAG}"},
                 "source ref": {"source_ref": "refs/heads/main"},
                 "source commit": {"commit": NEXT_COMMIT},
                 "before validity": {"signed": 1703980800},
                 "after validity": {"signed": 1704326400}}
        for label, claims in cases.items():
            with self.subTest(label=label):
                manifest, bundle, _ = self.release(**claims)
                self.reject(installer, "proof could not be verified", manifest.name, bundle.name)

    def test_untrusted_root_or_log_and_no_fallback(self):
        installer = self.render(*self.policy())
        # Assets and Cosign environment overrides cannot provide trust.
        untrusted = self.f.release / "trusted-root.json"
        untrusted.write_bytes(trusted_root(self.new))
        self.env.update({"COSIGN_TRUSTED_ROOT": str(untrusted), "SIGSTORE_ROOT_FILE": str(untrusted),
                         "SIGSTORE_REKOR_PUBLIC_KEY": str(self.new.path / "rekor.key")})
        for authority, log in ((self.new, self.old), (self.old, self.new)):
            with self.subTest(authority=authority.path.name, log=log.path.name):
                manifest, bundle, _ = self.release(authority=authority, log=log)
                self.f.sign(manifest)
                self.reject(installer, "proof could not be verified", manifest.name, bundle.name)
        bundle.unlink()
        self.reject(installer, "Could not download", manifest.name, bundle.name)

    def test_missing_or_tampered_proof_material(self):
        installer = self.render(*self.policy())
        manifest, bundle, _ = self.release()
        valid = bundle.read_bytes()
        for changed in ("missing proof", "missing timestamp", "proof path", "checkpoint", "SET", "log index",
                        "signature", "duplicate"):
            with self.subTest(changed=changed):
                data = json.loads(valid)
                entry = data["verificationMaterial"]["tlogEntries"][0]
                if changed == "missing proof":
                    del entry["inclusionProof"]
                elif changed == "missing timestamp":
                    del entry["inclusionPromise"]
                elif changed == "proof path":
                    entry["inclusionProof"]["hashes"] = ["A" * 43 + "="]
                elif changed == "checkpoint":
                    checkpoint = entry["inclusionProof"]["checkpoint"]
                    checkpoint["envelope"] = checkpoint["envelope"].replace(" - 123", " - 456")
                elif changed == "SET":
                    entry["inclusionPromise"]["signedEntryTimestamp"] = "YQ=="
                elif changed == "log index":
                    entry["logIndex"] = "7"
                elif changed == "signature":
                    data["messageSignature"]["signature"] = "YQ=="
                raw = canonical(data)
                if changed == "duplicate":
                    raw = raw.replace(b'"mediaType":', b'"mediaType":"other","mediaType":', 1)
                bundle.write_bytes(raw)
                self.reject(installer, "proof could not be verified", manifest.name, bundle.name)

    def test_authenticate_bytes_then_enforce_manifest_contract(self):
        installer = self.render(*self.policy())
        manifest, bundle, archive = self.release()
        valid = manifest.read_bytes()
        manifest.write_bytes(valid + b"\n")
        self.reject(installer, "proof could not be verified", manifest.name, bundle.name)
        cases = ({"changes": {"product": "other"}}, {"changes": {"arch": "aarch64"}},
                 {"changes": {"version": NEXT_TAG[1:]}}, {"changes": {"commit": NEXT_COMMIT}},
                 {"name": "../unsafe.tar.gz"}, {"raw": valid.replace(b'"schema":1', b'"schema":1,"schema":1')},
                 {"raw": valid.replace(b'"kind":"tar"', b'"kind":"rpm"')},
                 {"raw": valid.replace(b'"min_glibc":"2.17"', b'"min_glibc":"999.0"')})
        labels = ("product", "architecture", "version", "commit", "asset name", "duplicate field", "package kind", "glibc")
        for label, changes in zip(labels, cases, strict=True):
            with self.subTest(label=label):
                self.release(**changes)
                message = "needs glibc 999.0" if label == "glibc" else "signed release details do not match"
                self.reject(installer, message, manifest.name, bundle.name)
        self.release()
        archive.write_bytes(b"different file with the expected name")
        self.reject(installer, "download does not match", manifest.name, bundle.name, archive.name)

    def test_root_and_identity_rotation_and_offline_rollback(self):
        old_workflow, = PROFILE["workflows"]
        new_workflow = ".github/workflows/approve-linux.yml"
        installer = self.render(*self.policy(self.old, self.new, workflows=[old_workflow, new_workflow]))
        self.release()
        first = self.run_install(installer, "--update", TAG)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertTrue(self.stage.exists() and self.version_probe.exists())
        self.release(tag=NEXT_TAG, authority=self.new, workflow=new_workflow)
        second = self.run_install(installer, "--update", NEXT_TAG, tag=NEXT_TAG)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual((self.f.bin / "rex-gui").read_bytes(), self.clients[NEXT_TAG])
        self.env["REX_TEST_EXPIRE"] = "1"
        (self.f.tools / "cosign").unlink()
        (self.f.tools / "curl").unlink()
        self.assertEqual(self.run_install(installer, "--rollback").returncode, 0)
        self.assertEqual((self.f.bin / "rex-gui").read_bytes(), self.clients[TAG])
        self.assertEqual(self.f.requests(), [])
        self.assertFalse(self.version_probe.exists())

    def test_failed_update_preserves_verified_install(self):
        installer = self.render(*self.policy())
        self.release()
        first = self.run_install(installer, "--update", TAG)
        self.assertEqual(first.returncode, 0, first.stderr)
        manifest, bundle, _ = self.release(tag=NEXT_TAG, issuer="https://issuer.example.invalid")
        self.reject(installer, "proof could not be verified", manifest.name, bundle.name, tag=NEXT_TAG)
        self.assertEqual((self.f.bin / "rex-gui").read_bytes(), self.clients[TAG])

    def test_retired_identity_or_root_is_rejected(self):
        manifest, bundle, _ = self.release()
        identity_retired = self.render(*self.policy(self.old, self.new, workflows=[".github/workflows/approve-linux.yml"]))
        self.reject(identity_retired, "proof could not be verified", manifest.name, bundle.name)
        root_retired = self.render(*self.policy(self.new), name="root-retired.sh")
        self.reject(root_retired, "proof could not be verified", manifest.name, bundle.name)

    def test_missing_or_unsupported_verifier_and_expired_policy(self):
        trust = self.policy()
        installer = self.render(*trust)
        release = self.release()
        cosign = self.f.tools / "cosign"
        cosign.unlink()
        for unsupported in (False, True):
            with self.subTest(unsupported=unsupported):
                if unsupported:
                    self.f.stub("cosign", f'touch "{self.version_probe}"\nprintf "Verified OK\\n"\n')
                self.reject(installer, "needs Cosign 3.1.6")
                result = self.offline_verify(*trust, *release)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertIn("needs Cosign 3.1.6", result.stderr)
                self.assertFalse(self.version_probe.exists())
        self.env["REX_TEST_EXPIRE"] = "1"
        self.reject(installer, "Release verification expired")

    def test_exact_tag_required_and_policy_not_replaceable(self):
        policy, root = self.policy()
        installer = self.render(policy, root)
        self.f.release.joinpath(root.name).write_bytes(trusted_root(self.new))
        self.env["REX_OX_SIGSTORE_POLICY"] = str(policy)
        policy.unlink()
        root.unlink()
        self.reject(installer, "exact release tag", tag="v1.2.5")
        result = self.run_install(installer)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("exact release tag", result.stderr)
        self.assertEqual(self.f.requests(), [])
        self.assertFalse(self.stage.exists() or self.version_probe.exists())

    def test_renderer_rejects_production_with_fixture_root_or_substituted_trust(self):
        policy, root = self.policy(profile="production", repository="zzwong/rex-ox")
        command = [sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", "--sigstore-policy", policy,
                   "--trusted-root", root, self.f.root / "unapproved.sh"]
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verification policy is invalid", result.stderr)
        self.policy()
        root.write_bytes(trusted_root(self.new))
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verification policy is invalid", result.stderr)


class MaintainerProofTests(ReleaseProofFixture, unittest.TestCase):
    build_fixture_clients = False
    tag = "rehearsal-linux-007"

    def setUp(self):
        super().setUp()
        spec = importlib.util.spec_from_file_location("check_proofs", SCRIPTS / "release/check-proofs.py")
        self.checker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.checker)
        self.root = self.f.root / "test-trusted-root.json"
        self.root.write_bytes(trusted_root(self.old))
        self.enterContext(patch.multiple(self.checker, REPOSITORY=FIXTURE_REPOSITORY,
                                         ROOT=self.root, ROOT_SHA256=sha256(self.root.read_bytes()).hexdigest(),
                                         ROOT_REVIEW_EXPIRES=date.max))
        self.docs = self.f.root / "documents"
        self.docs.mkdir(mode=0o700)
        self.records = self.checker.documents(TAG[1:])
        common = dict(version=TAG[1:], commit=COMMIT, min_glibc="2.39")
        self.data = {
            "x86": release_manifest.encode_manifest(**common, arch="x86_64", digests={"tar": "1" * 64, "rpm": "2" * 64}),
            "arm": release_manifest.encode_manifest(**common, arch="aarch64", digests={"tar": "3" * 64, "rpm": "5" * 64}),
            "deb": release_manifest.encode_deb_manifest(**common, tar_sha256="1" * 64, sha256="4" * 64),
            "arm-deb": release_manifest.encode_deb_manifest(**common, arch="arm64", tar_sha256="3" * 64, sha256="6" * 64),
        }
        self.approved = {f"{key.upper().replace('-', '_')}_MANIFEST_SHA": sha256(raw).hexdigest()
                         for key, raw in self.data.items()}
        # Use the location the signing job will check, with the real pinned
        # Cosign and temporary authority instead of live Sigstore services.
        (self.f.root / "cosign").symlink_to(self.cosign)

    def bundle(self, key, *, tag=None, authority=None, **changes):
        tag = tag or self.tag
        claims = modern_claims() | {13: "ASN1:UTF8String:" + COMMIT, 14: f"ASN1:UTF8String:refs/tags/{tag}"}
        opts = {"workflow": self.checker.WORKFLOW, "fulcio_claims": claims} | changes
        return (authority or self.old).bundle(self.data[key], tag, **opts)

    def write_set(self, tag=None):
        for key, (name, _) in self.records.items():
            (self.docs / name).write_bytes(self.data[key])
            self.proof(key).write_bytes(canonical(self.bundle(key, tag=tag)))

    def proof(self, key):
        return self.docs / self.checker.proof_name(self.records[key][0])

    def publish(self, mode="rehearse", tag=None, **overrides):
        env = self.approved | dict(MODE=mode, TAG=tag or self.tag, VERSION=TAG[1:], SOURCE_SHA=COMMIT,
                                   GITHUB_OUTPUT=str(self.f.root / "outputs")) | overrides
        self.checker.publish(self.f.root, env)

    def refused(self, message, **overrides):
        with self.assertRaisesRegex(ValueError, message):
            self.publish(**overrides)
        self.assertFalse((self.f.root / "verified").exists())
        self.assertFalse((self.f.root / "outputs").exists())
        self.assertFalse((self.f.root / "package-checksums.txt").exists())

    def test_verified_handoff_has_four_bundles_and_six_distinct_package_checksums(self):
        self.write_set()
        self.publish()
        files = self.f.root / "verified"
        self.assertEqual(set(files.iterdir()), {files / self.proof(key).name for key in self.records})
        hashes = []
        for key in self.records:
            signed = self.proof(key).read_bytes()
            self.assertEqual((files / self.proof(key).name).read_bytes(), signed)
            hashes.append(f"{key}-proof-sha={sha256(signed).hexdigest()}")
        subjects = self.f.root / "package-checksums.txt"
        self.assertCountEqual((self.f.root / "outputs").read_text().splitlines(), hashes + [f"subject-checksums={subjects}"])
        self.assertEqual(subjects.read_text().splitlines(), [
            f"{'5' * 64}  rex-ox-1.2.3-1.aarch64.rpm",
            f"{'2' * 64}  rex-ox-1.2.3-1.x86_64.rpm",
            f"{'3' * 64}  rex-ox-1.2.3-linux-aarch64.tar.gz",
            f"{'1' * 64}  rex-ox-1.2.3-linux-x86_64.tar.gz",
            f"{'4' * 64}  rex-ox_1.2.3-1_amd64.deb",
            f"{'6' * 64}  rex-ox_1.2.3-1_arm64.deb",
        ])

    def test_signed_debian_manifest_must_bind_its_tarball_at_verification(self):
        approved = self.data.copy()
        for key, arch in (("deb", "amd64"), ("arm-deb", "arm64")):
            original = json.loads(approved[key])
            inputs = dict(version=TAG[1:], arch=arch, commit=COMMIT, tar_sha256=original["tar_sha256"],
                          sha256=original["asset"]["sha256"], min_glibc=original["asset"]["min_glibc"])
            for changes in ({"tar_sha256": "7" * 64}, {"min_glibc": "2.38"}):
                with self.subTest(arch=arch, changes=changes):
                    raw = release_manifest.encode_deb_manifest(**(inputs | changes))
                    self.data = approved | {key: raw}
                    self.write_set()
                    prefix = self.checker.output_prefix(key)
                    self.refused(f"{arch} Debian manifest does not match its tarball manifest",
                                 **{f"{prefix}_MANIFEST_SHA": sha256(raw).hexdigest()})

    def test_draft_assembly_and_read_back_use_real_fixture_proofs(self):
        maintainer = runpy.run_path(str(SCRIPTS / "test-maintainer-release.py"))

        class RecordingDraft(maintainer["DraftTests"]):
            fixture_proofs = False

        draft = RecordingDraft()
        self.addCleanup(draft.doCleanups)
        draft.setUp()
        self.enterContext(patch.multiple(draft.draft.proofs, REPOSITORY=FIXTURE_REPOSITORY,
                                         ROOT=self.root, ROOT_SHA256=sha256(self.root.read_bytes()).hexdigest(),
                                         ROOT_REVIEW_EXPIRES=date.max))

        def signed(data, env, *, tag=None):
            tag = tag or env["TAG"]
            commit = env["SOURCE_SHA"]
            claims = modern_claims() | {13: f"ASN1:UTF8String:{commit}", 14: f"ASN1:UTF8String:refs/tags/{tag}"}
            return canonical(self.old.bundle(data, tag, commit=commit, workflow=draft.draft.proofs.WORKFLOW, fulcio_claims=claims))

        draft.stage_handoffs(sign=signed)
        (draft.scratch / "cosign").symlink_to(self.cosign)
        draft.check()
        draft.write()
        self.assertEqual(len(draft.uploads), 20)
        self.assertIn("Read-back passed for all 20 attachments", Path(draft.env["GITHUB_STEP_SUMMARY"]).read_text())
        draft.requests.clear()
        draft.uploads.clear()

        def arm_deb_with_wrong_tag(raw, env):
            tag = self.tag if json.loads(raw)["arch"] == "arm64" else env["TAG"]
            return signed(raw, env, tag=tag)

        draft.stage_handoffs(sign=arm_deb_with_wrong_tag)
        (draft.scratch / "cosign").symlink_to(self.cosign)
        draft.refused("could not be verified")

    def test_rehearsal_and_production_claims_cannot_substitute_for_each_other(self):
        self.write_set()
        self.refused("could not be verified", mode="release", tag=TAG)
        self.refused("workspace version tag", mode="release")
        self.refused("workspace version tag", tag=TAG)
        self.write_set(TAG)
        self.refused("could not be verified")
        self.publish(mode="release", tag=TAG)

    def test_cosign_failure_diagnostics_are_bounded_and_rehearsal_only(self):
        tool_error = b"invalid signature\n::error::forged annotation\n##[group]\x1b" + b"x" * 4096 + b"stop"
        for mode, tag in (("rehearse", self.tag), ("release", TAG)):
            with self.subTest(mode=mode):
                self.write_set(tag)
                stderr = StringIO()
                with redirect_stderr(stderr), patch("release_verify.subprocess.run", return_value=subprocess.CompletedProcess(
                        ["cosign"], 1, stdout=b"", stderr=tool_error)):
                    self.refused("could not be verified", mode=mode, tag=tag)
                if mode == "release":
                    self.assertEqual(stderr.getvalue(), "")
                else:
                    header, excerpt = stderr.getvalue().rstrip().split(": ", 1)
                    self.assertIn("Cosign verify-blob stderr for", header)
                    self.assertIn("invalid signature", excerpt)
                    self.assertLessEqual(len(excerpt.encode()), 2048)
                    self.assertFalse(any(marker in excerpt for marker in ("stop", "\n", "\x1b", "::", "##[")))

    def test_stale_pin_extra_file_changed_bytes_and_swapped_proofs_fail(self):
        self.write_set()
        with patch.object(self.checker, "ROOT_SHA256", "f" * 64):
            self.refused("does not match the reviewed SHA-256")
        with patch.object(self.checker, "ROOT_REVIEW_EXPIRES", date(2020, 1, 1)):
            self.refused("trust review has expired")
        extra = self.docs / "extra"
        extra.touch()
        self.refused("only the four manifests")
        extra.unlink()
        manifest = self.docs / self.records["arm-deb"][0]
        manifest.write_bytes(self.data["arm-deb"] + b"\n")
        self.refused("differs from the approved SHA-256")
        manifest.write_bytes(self.data["arm-deb"])
        self.refused("differs from the approved SHA-256", ARM_DEB_MANIFEST_SHA=self.approved["DEB_MANIFEST_SHA"])
        proof = self.proof("arm-deb")
        proof.unlink()
        self.refused("only the four manifests")
        proof.write_bytes(self.proof("deb").read_bytes())
        self.refused("could not be verified")

    def test_wrong_exact_identity_and_claims_or_untrusted_time_fail(self):
        self.write_set()
        for name, options in (
                ("tag", {"tag": "rehearsal-linux-008"}), ("issuer", {"issuer": "https://issuer.example.invalid"}),
                ("workflow", {"workflow": ".github/workflows/preview.yml"}), ("repo", {"repo": "other-fixture/rex-ox"}),
                ("legacy commit", {"commit": NEXT_COMMIT}), ("legacy ref", {"source_ref": "refs/heads/main"}),
                ("legacy repo", {"source_repo": "other-fixture/rex-ox"}),
                ("untrusted CA", {"authority": self.new}), ("untrusted log", {"log": self.new}),
                ("no SCT", {"sct": False}), ("outside leaf validity", {"signed": 1704326400})):
            with self.subTest(name=name):
                self.proof("arm").write_bytes(canonical(self.bundle("arm", **options)))
                self.refused("could not be verified")
        claims = modern_claims() | {13: "ASN1:UTF8String:" + COMMIT, 14: f"ASN1:UTF8String:refs/tags/{self.tag}"}
        for oid, value in ((12, "ASN1:UTF8String:https://github.com/other-fixture/rex-ox"),
                           (13, "ASN1:UTF8String:" + NEXT_COMMIT), (14, "ASN1:UTF8String:refs/heads/main"),
                           (12, None), (13, None), (14, None)):
            with self.subTest(oid=oid, value=value):
                self.proof("arm").write_bytes(canonical(self.bundle("arm", fulcio_claims=claims | {oid: value})))
                self.refused("could not be verified")

    def test_bad_rekor_proofs_and_unqualified_formats_fail(self):
        self.write_set()
        signed = self.proof("arm").read_bytes()
        for changed in ("rekor v2", "only RFC3161", "both timestamp types", "no SET", "bad SET",
                        "no inclusion", "bad inclusion", "no checkpoint", "bad checkpoint"):
            with self.subTest(changed=changed):
                bundle = json.loads(signed)
                material = bundle["verificationMaterial"]
                entry, = material["tlogEntries"]
                inclusion = entry["inclusionProof"]
                if changed == "rekor v2":
                    entry["kindVersion"] = {"kind": "hashedrekord", "version": "0.0.2"}
                elif changed in ("only RFC3161", "both timestamp types"):
                    material["timestampVerificationData"] = {"rfc3161Timestamps": [{"signedTimestamp": "YQ=="}]}
                    if changed == "only RFC3161":
                        entry.pop("inclusionPromise")
                elif changed == "no SET":
                    entry.pop("inclusionPromise")
                elif changed == "bad SET":
                    entry["inclusionPromise"]["signedEntryTimestamp"] = "YQ=="
                elif changed == "no inclusion":
                    entry.pop("inclusionProof")
                elif changed == "bad inclusion":
                    inclusion["hashes"] = ["A" * 43 + "="]
                elif changed == "no checkpoint":
                    inclusion.pop("checkpoint")
                elif changed == "bad checkpoint":
                    checkpoint = inclusion["checkpoint"]
                    checkpoint["envelope"] = checkpoint["envelope"].replace(" - 123", " - 456")
                self.proof("arm").write_bytes(canonical(bundle))
                self.refused("could not be verified")

    def test_summary_reports_unsupported_format_without_copying_raw_proof_fields(self):
        bundle = self.bundle("arm")
        bundle["verificationMaterial"] = {
            "tlogEntries": [{"kindVersion": {"kind": "hashedrekord", "version": "0.0.2"},
                             "inclusionProof": {"checkpoint": {"envelope": "untrusted body"}}}],
            "timestampVerificationData": {"rfc3161Timestamps": [{"signedTimestamp": "untrusted body"}]},
        }
        raw = canonical(bundle)
        summary = "\n".join(self.checker.proof_description(raw))
        for text in ("v0.3+json", "`hashedrekord` / `0.0.2`", "SET: No", "inclusion proof: Yes", "checkpoint: Yes",
                     "RFC 3161 timestamps: Yes"):
            self.assertIn(text, summary)
        self.assertNotIn("untrusted body", summary)


def native_recipient_tests(package, commit):
    arch = os.uname().machine
    name = re.fullmatch(rf"rex-ox-({release_manifest.VERSION})-linux-{arch}\.tar\.gz", package.name)
    if not name or not package.is_file() or not re.fullmatch(release_manifest.COMMIT, commit):
        sys.exit(f"Pass a Rex Ox tarball named rex-ox-X.Y.Z-linux-{arch}.tar.gz and its 40-character "
                 "lowercase Git commit to --native-recipient.")
    version = name[1]
    tag = f"v{version}"

    class NativeRecipientProofTests(ReleaseProofFixture, unittest.TestCase):
        build_fixture_clients = False

        def test_verify_and_enroll_local_package(self):
            (self.f.tools / "uname").unlink()
            (self.f.tools / "uname").symlink_to(shutil.which("uname"))
            policy, root = self.policy(tags={tag: commit})
            installer = self.render(policy, root, enroll=True)
            # This test uses the recipient's glibc. It does not measure the package's glibc floor.
            glibc = os.confstr("CS_GNU_LIBC_VERSION").split()[1]
            manifest, bundle, archive = self.release(tag=tag, arch=arch, commit=commit, archive_source=package,
                                                     min_glibc=glibc)
            verified = subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "release_verify.py", version, arch, "tar",
                                       manifest, bundle, archive, "--sigstore-policy", policy, "--trusted-root", root],
                                      env=self.env, capture_output=True, text=True)
            self.assertEqual(verified.returncode, 0, verified.stderr)
            self.assertIn(f"Verified {archive.name}", verified.stdout)
            installed = self.run_install(installer, tag, tag=tag)
            self.assertEqual(installed.returncode, 0, installed.stderr)
            self.assertEqual(self.f.requests(), [f"{tag} {asset.name}" for asset in (manifest, bundle, archive)])
            self.assertTrue(self.stage.exists())
            for client in ("rex-gui", "rex-tui"):
                output = subprocess.check_output([self.f.bin / client, "--version"], env=self.env, text=True,
                                                 stdin=subprocess.DEVNULL, timeout=10)
                identity = re.fullmatch(rf"{client} {re.escape(version)} \(([0-9a-f]{{7,40}})\)\n", output)
                self.assertIsNotNone(identity, output)
                self.assertTrue(commit.startswith(identity[1]), output)

    return unittest.defaultTestLoader.loadTestsFromTestCase(NativeRecipientProofTests)


def archive_historical_sources(tmp):
    message = (f"The historical migration test needs commit {MIGRATION_BUILD}. "
               "Run scripts/check.sh release-proof-historical in a checkout that contains that commit and its scripts.")
    if not (git := shutil.which("git")):
        sys.exit("Install Git to run the historical migration test.")
    # Use this checkout's local objects, including in a partial clone.
    env = {"PATH": os.environ.get("PATH", os.defpath), "TMPDIR": str(tmp.parent), "LC_ALL": "C",
           "GIT_ALLOW_PROTOCOL": "", "GIT_NO_LAZY_FETCH": "1", "GIT_NO_REPLACE_OBJECTS": "1"}
    result = subprocess.run([git, "archive", "--output", tmp / "migration-sources.tar", MIGRATION_BUILD, "scripts"],
                            cwd=SCRIPTS.parent, env=env, capture_output=True, text=True)
    if result.returncode:
        sys.exit(f"{message}\nGit archive: {result.stderr.strip()}")


def offline_suite(mode, native=None, test_args=()):
    with tempfile.TemporaryDirectory(prefix="proof-offline-", dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp:
        tmp = Path(tmp)
        if mode == "historical":
            archive_historical_sources(tmp)
        if not shutil.which("cosign"):
            sys.exit("The release proof tests need the pinned Cosign on PATH.")
        bwrap = shutil.which("bwrap")
        if not bwrap:
            sys.exit("The release proof tests need Bubblewrap (bwrap) on PATH.")
        arch = os.uname().machine
        if arch not in COSIGN_SHA256:
            sys.exit("The release proof tests need x86-64 or AArch64 Linux.")
        with ExitStack() as stack:
            try:
                cosign = stack.enter_context(pinned_cosign(scratch_parent=tmp.parent))
            except ValueError as error:
                sys.exit(str(error))
            return run_sandbox(bwrap, cosign, tmp, mode, native, test_args)


def run_sandbox(bwrap, cosign, tmp, mode, native, test_args):
    mounts, suite_args = [], ["--offline-suite", mode]
    if native:
        package, commit = native
        package = Path(package).absolute()
        if not package.is_file():
            sys.exit("Pass a local Rex Ox tarball to --native-recipient.")
        sandbox_package = Path("/inputs") / package.name
        mounts = ["--ro-bind", package, sandbox_package]
        suite_args.extend(["--native-input", sandbox_package, commit])
    if test_args:
        suite_args.extend(["--", *test_args])
    dpkg = Path("/var/lib/dpkg")
    # A foreign dpkg executable may be installed without a populated database.
    if Path("/usr/bin/dpkg-query").exists() and (
            not (dpkg / "status").is_file() or not (dpkg / "status").stat().st_size):
        dpkg = tmp / "dpkg"
        (dpkg / "info").mkdir(parents=True)
        (dpkg / "status").write_text("Package: lab-example\nStatus: install ok installed\nArchitecture: all\n"
                                     "Version: 1\nMaintainer: Lab <lab@example.invalid>\n"
                                     "Description: Synthetic package\n")
        (dpkg / "info/lab-example.list").write_text("/lab-example\n")
    # The fresh mount root gives the sandbox user ownership of the install's
    # parent directories. Only the test scratch is writable on the host.
    result = subprocess.run(
        [bwrap, "--unshare-net", "--unshare-pid", "--new-session", "--die-with-parent",
         "--tmpfs", "/", "--ro-bind", "/usr", "/usr",
         "--ro-bind", "/etc", "/etc", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
         "--symlink", "usr/lib64", "/lib64", "--dev", "/dev", "--proc", "/proc", "--dir", "/tmp",
         "--ro-bind-try", dpkg, "/var/lib/dpkg", "--ro-bind-try", "/var/lib/rpm", "/var/lib/rpm",
         "--ro-bind-try", "/var/lib/pacman", "/var/lib/pacman",
         "--ro-bind", SCRIPTS, "/scripts", "--ro-bind", SCRIPTS.parent / "packaging", "/packaging",
         "--ro-bind", SCRIPTS.parent / "LICENSE", "/LICENSE", "--ro-bind", cosign, "/tools/cosign",
         *mounts, "--bind", tmp, "/var/tmp/proof", "--clearenv", "--setenv", "PATH", "/tools:/usr/bin:/bin",
         "--setenv", "HOME", "/var/tmp/proof", "--setenv", "TMPDIR", "/var/tmp/proof",
         "--chdir", "/var/tmp/proof", "--", "/usr/bin/python3", "-I", "-B", f"/scripts/{Path(__file__).name}",
         *suite_args],
        stdin=subprocess.DEVNULL,
    )
    return result.returncode


def selected_tests(mode, module):
    loader = unittest.defaultTestLoader
    historical = ReleaseProofTests(HISTORICAL_CASE)
    if mode == "historical":
        return unittest.TestSuite([historical])
    return unittest.TestSuite(test for group in loader.loadTestsFromModule(module) for test in group
                              if test != historical)


class ProofTestProgram(unittest.TestProgram):
    def __init__(self, suite, module, test_args):
        self.available_tests = tuple(suite)
        super().__init__(module=module, argv=[sys.argv[0], *test_args], verbosity=2, exit=False)

    def createTests(self):
        # Select only from this mode's suite. A unittest name must not load
        # another test module or bypass the historical prerequisite.
        tests = self.available_tests
        if self.testNames is not None:
            requested = []
            for name in self.testNames:
                matches = []
                for test in tests:
                    qualified = test.id()
                    short = ".".join(qualified.rsplit(".", 2)[-2:])
                    if any(value == name or value.startswith(f"{name}.") for value in (qualified, short)):
                        matches.append(test)
                if not matches:
                    sys.exit(f"No release proof tests matched {name!r}.")
                requested.extend(matches)
            tests = requested
        if self.testNamePatterns:
            tests = [test for test in tests if any(fnmatchcase(test.id(), pattern) for pattern in self.testNamePatterns)]
        self.test = unittest.TestSuite(tests)
        if not self.test.countTestCases():
            sys.exit("No release proof tests matched the selection.")


def run_suite(mode, module, native=None, test_args=()):
    if any(name != "lo" for _, name in socket.if_nameindex()):
        sys.exit("The release proof sandbox has an external network interface. "
                 "Run the tests with Bubblewrap network isolation enabled.")
    if mode != "native-recipient" and os.uname().machine != ARCH:
        sys.exit("The full proof suite and historical migration test require x86-64 Linux. "
                 "To check a local tarball on AArch64 Linux, run "
                 "python3 -I -B scripts/test-release-proof.py --native-recipient TARBALL COMMIT.")
    suite = native_recipient_tests(Path(native[0]), native[1]) if native else selected_tests(mode, module)
    result = ProofTestProgram(suite, module, test_args).result
    return 0 if result.wasSuccessful() and result.testsRun > 0 and not result.skipped else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     epilog="Pass unittest names or options to select tests. Use -- --help "
                                            "for unittest options.")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--historical", action="store_const", const="historical", dest="mode",
                       help="test migration of an existing v1 tarball install; "
                            "requires the exact reviewed source commit and its scripts")
    modes.add_argument("--native-recipient", nargs=2, metavar=("TARBALL", "COMMIT"),
                       help="test offline verification and enrollment of a local tarball; "
                            "pass the full Git commit used to build it")
    modes.add_argument("--offline-suite", choices=("current", "historical", "native-recipient"), help=argparse.SUPPRESS)
    parser.add_argument("--native-input", nargs=2, help=argparse.SUPPRESS)
    args, test_args = parser.parse_known_args()
    if "--" in test_args:
        test_args.remove("--")
    if args.offline_suite:
        if (args.offline_suite == "native-recipient") != bool(args.native_input):
            parser.error("The native recipient check needs a tarball and its full source commit.")
        sys.exit(run_suite(args.offline_suite, sys.modules[__name__], args.native_input, test_args))
    sys.exit(offline_suite("native-recipient" if args.native_recipient else args.mode or "current",
                           args.native_recipient, test_args))
