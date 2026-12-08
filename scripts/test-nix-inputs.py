#!/usr/bin/env python3
"""Exercise the Nix recipe's verification and staging path without a Nix store."""

from hashlib import sha256
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
NIX = SCRIPTS.parent / "packaging/nix"
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]
from release_proof_fixture import Authority, REPOSITORY, WORKFLOW, canonical, trusted_root
from release_verify import COSIGN_SHA256, _check_cosign


def payload_helpers():
    fixture = runpy.run_path(str(SCRIPTS / "test-release-payload.py"))["ReleasePayloadTests"]
    return fixture.fixture, fixture.write_archive, fixture.root_name, fixture.entry, fixture.assert_tree


payload_fixture, write_archive, root_name, tar_entry, assert_tree = payload_helpers()
TAG = "v1.2.3"
VERSION = TAG[1:]
ARCH = "x86_64"
COMMIT = "a" * 40
BASE = f"rex-ox-{VERSION}-linux-{ARCH}"

# Keep the production verifier and its certificate-claim checks. Make the
# default snapshot base unavailable so the fixture needs the explicit path.
FIXTURE_TRUST = '''
ROOT = {root!r}
verify.PRODUCTION_ROOT_SHA256 = {digest!r}
verify.PRODUCTION_REPOSITORY = {repo!r}
verify.PRODUCTION_WORKFLOW = {workflow!r}
import release_discovery_trust as trust
trust.PRODUCTION_REPOSITORY = {repo!r}
trust.PRODUCTION_REPOSITORY_ID = "123"
trust.PRODUCTION_OWNER_ID = "456"

class FixtureClock:
    @staticmethod
    def now(tz):
        from datetime import datetime
        return datetime({day}, tzinfo=tz)

verify.datetime = FixtureClock

def download(*args, **kwargs):
    raise AssertionError("Local package verification must not download files.")

verify.SNAPSHOT_BASE = "/nonexistent-var-tmp"
'''


class NixInputTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        _check_cosign()
        cls.cosign = Path(shutil.which("cosign")).resolve()
        cls.scratch = Path(cls.enterClassContext(tempfile.TemporaryDirectory(
            prefix="nix-inputs-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        cls.authority = Authority(cls.scratch / "authority")
        cls.root = trusted_root(cls.authority)

    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.scratch)))
        self.downloads = self.work / "inputs"
        self.downloads.mkdir(mode=0o700)
        self.installer = self.work / "tag-tree/scripts/install-release.sh"
        self.installer.parent.mkdir(parents=True)
        for name in ("stage-nix-release.py", "release_manifest.py", "release_payload.py", "release_verify.py"):
            shutil.copyfile(SCRIPTS / name, self.installer.parent / name)
        self.render_installer()
        self.archive = self.downloads / f"{BASE}.tar.gz"
        self.manifest = self.downloads / f"{BASE}.manifest-v1.json"
        self.bundle = self.manifest.with_suffix(".json.sigstore.json")
        self.files = payload_fixture(ARCH)
        write_archive(self, self.files)
        self.document = {
            "schema": 1, "product": "rex-ox", "version": VERSION, "arch": ARCH, "commit": COMMIT,
            "assets": [{"kind": "tar", "name": self.archive.name, "min_glibc": "2.17",
                        "sha256": sha256(self.archive.read_bytes()).hexdigest()},
                       {"kind": "rpm", "name": f"rex-ox-{VERSION}-1.{ARCH}.rpm", "min_glibc": "2.17",
                        "sha256": "b" * 64}],
        }
        # These are never read as trust inputs in Sigstore mode.
        for name in ("install-release.sh", "cosign"):
            (self.downloads / name).write_text('#!/bin/sh\necho "Unexpected download execution" >&2\nexit 0\n')
            (self.downloads / name).chmod(0o700)
        self.env = {"PATH": str(Path(sys.executable).parent) + ":" + os.environ["PATH"],
                    "HOME": str(self.work), "TMPDIR": "/dev/null", "LC_ALL": "C"}

    root_name = staticmethod(root_name)
    entry = staticmethod(tar_entry)

    def render_installer(self, *, day="2026, 12, 1", fixture=True):
        source = (SCRIPTS / "install-release.sh").read_text()
        marker = '\nif __name__ == "__main__":'
        self.assertEqual(source.count(marker), 1)
        overrides = FIXTURE_TRUST.format(root=self.root, digest=sha256(self.root).hexdigest(),
                                         repo=REPOSITORY, workflow=WORKFLOW, day=day)
        if not fixture:
            overrides = overrides[overrides.index("class FixtureClock:"):]
        self.installer.write_text(source.replace(marker, f"\n{overrides}{marker}"))

    def sign(self, *, tag=TAG, commit=COMMIT, **changes):
        data = canonical(self.document | changes)
        self.manifest.write_bytes(data)
        self.bundle.write_bytes(canonical(self.authority.bundle(data, tag, commit=commit, log_index=4_000_000_000,
            fulcio_claims={11: "ASN1:UTF8String:github-hosted", 12: f"ASN1:UTF8String:https://github.com/{REPOSITORY}",
                           13: f"ASN1:UTF8String:{commit}", 14: f"ASN1:UTF8String:refs/tags/{tag}",
                           15: "ASN1:UTF8String:123", 17: "ASN1:UTF8String:456"})))

    def run_stage(self, *, cosign=None, work=None):
        work = work or Path(tempfile.mkdtemp(dir=self.work))
        result = subprocess.run(
            [sys.executable, "-I", "-B", self.installer.with_name("stage-nix-release.py"), VERSION,
             work, self.archive, self.manifest, self.bundle, cosign or self.cosign],
            cwd=self.downloads, env=self.env, capture_output=True, text=True, timeout=60)
        return work, result

    def reject(self, message, **kwargs):
        work, result = self.run_stage(**kwargs)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertNotIn("Unexpected download execution", result.stderr)
        self.assertFalse((work / "staged").exists())
        self.assertEqual(list((work / "snapshots").iterdir()), [])

    def test_recipe_cosign_pin_matches_installer(self):
        recipe = (NIX / "default.nix").read_text()
        self.assertEqual(re.findall(r'cosignSha256 = "([a-f0-9]{64})";', recipe), [COSIGN_SHA256[ARCH]])

    def test_stage_authenticated_copy_and_preserve_share(self):
        self.sign()
        # The installer must never accept the same bytes with production trust.
        self.render_installer(fixture=False)
        self.reject("release proof could not be verified")
        self.render_installer()
        work, result = self.run_stage()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Verified {self.archive.name}", result.stderr)
        self.assertNotIn("Unexpected download execution", result.stderr)
        assert_tree(self, Path(result.stdout.strip()), self.files)
        downloads = work / "downloads"
        self.assertEqual(stat.S_IMODE(downloads.stat().st_mode), 0o700)
        self.assertEqual({p.name for p in downloads.iterdir()}, {self.archive.name, self.manifest.name, self.bundle.name})
        for path in downloads.iterdir():
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o400)
            self.assertFalse(path.is_symlink())
        self.assertEqual(list((work / "snapshots").iterdir()), [])

    def test_checker_rejects_archive_name_and_pin_mismatches(self):
        self.sign()
        renamed = self.archive.with_name("wrong-name.tar.gz")
        shutil.copyfile(self.archive, renamed)
        pins = self.work / "release-pins.json"
        valid = {"version": VERSION, "arch": ARCH, "sha256": self.document["assets"][0]["sha256"]}
        for archive, pin_doc, diagnostic in (
                (renamed, valid, "archive name or SHA-256 does not match"),
                (self.archive, valid | {"version": "1.2.4"}, "archive name or SHA-256 does not match"),
                (self.archive, valid | {"arch": "aarch64"}, "pins must specify x86_64"),
                (self.archive, valid | {"sha256": "0" * 64}, "archive name or SHA-256 does not match")):
            with self.subTest(archive=archive.name, pins=pin_doc):
                pins.write_bytes(canonical(pin_doc))
                result = subprocess.run(
                    ["bash", SCRIPTS / "test-nix-package.sh", "--sigstore", self.work, pins, archive,
                     self.manifest, self.bundle, self.cosign],
                    env=self.env | {"TMPDIR": str(self.work)}, capture_output=True, text=True, timeout=20)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertIn(diagnostic, result.stderr)

    def test_reject_archive_that_differs_from_the_authenticated_digest(self):
        self.sign()
        self.archive.write_bytes(self.archive.read_bytes() + b"modified")
        # This is the independent signature gate even if new local pins match the modified bytes.
        self.reject("release asset digest does not match")

    def test_reject_wrong_signed_package_details(self):
        for changes in ({"version": "1.2.4"}, {"arch": "aarch64"},
                        {"assets": [self.document["assets"][0] | {"name": "unexpected.tar.gz"},
                                    self.document["assets"][1]]}):
            with self.subTest(changes=changes):
                self.sign(**changes)
                self.reject("signed release details do not match")
        self.sign(commit="b" * 40)
        self.reject("signed release details do not match")
        self.sign(tag="v1.2.4")
        self.reject("release proof could not be verified")

    def test_reject_bad_bundle_with_valid_openssh_inputs_present(self):
        self.sign()
        key = self.work / "fixture-key"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], env=self.env, check=True)
        signers = self.downloads / "allowed-signers"
        signers.write_text("rex-ox-release " + key.with_suffix(".pub").read_text())
        subprocess.run(["ssh-keygen", "-Y", "sign", "-f", key, "-n", "rex-ox-release-v1", self.manifest],
                       env=self.env, check=True, capture_output=True)
        signature = self.manifest.with_suffix(".json.sig")
        ssh_command = [sys.executable, "-I", "-B", SCRIPTS / "release_verify.py", VERSION, ARCH, "tar",
                       self.manifest, signature, self.archive, "--allowed-signers", signers,
                       "--snapshot-dir", self.work]
        result = subprocess.run(ssh_command, env=self.env, capture_output=True, text=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.bundle.write_bytes(b"invalid proof")
        self.reject("release proof could not be verified")
        signature.write_bytes(b"invalid OpenSSH proof")
        result = subprocess.run(ssh_command, env=self.env, capture_output=True, text=True, timeout=20)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("signature did not verify", result.stderr)

    def test_reject_manifest_bytes_changed_after_signing(self):
        self.sign()
        self.manifest.write_bytes(self.manifest.read_bytes() + b"\n")
        self.reject("release proof could not be verified")

    def test_reject_expired_policy_and_wrong_cosign(self):
        self.sign()
        self.render_installer(day="2027, 6, 1")
        self.reject("expired on 2027-06-01 UTC")
        self.render_installer()
        self.reject("needs Cosign", cosign=self.downloads / "cosign")

    def test_reject_missing_manifest_bundle_or_archive(self):
        self.sign()
        for path in (self.manifest, self.bundle, self.archive):
            with self.subTest(path=path.name):
                original = path.read_bytes()
                path.unlink()
                self.reject(path.name)
                path.write_bytes(original)

    def test_reject_build_directory_with_path_separator(self):
        work = self.work / "build:extra"
        work.mkdir(mode=0o700)
        _, result = self.run_stage(work=work)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("build directory must not contain a PATH separator", result.stderr)
        self.assertEqual(list(work.iterdir()), [])

    def test_reject_unsafe_snapshot_paths(self):
        self.sign()
        shared = self.work / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        child = shared / "private"
        child.mkdir(mode=0o700)
        link = self.work / "symlink"
        link.symlink_to(child, target_is_directory=True)
        sticky = self.work / "sticky"
        sticky.mkdir()
        sticky.chmod(0o1777)
        # Shared sticky directories are safe parents, but must not be the private leaf.
        for path, unsafe in ((child, shared), (shared, shared), (link, link), (sticky, sticky)):
            with self.subTest(path=path.name):
                result = subprocess.run(
                    ["sh", self.installer, "--verify-only", TAG, self.downloads, "tar", "--snapshot-dir", path],
                    env=self.env, capture_output=True, text=True, timeout=20)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"Unsafe signature snapshot directory: {unsafe}", result.stderr)
                _, result = self.run_stage(work=path)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"Unsafe signature snapshot directory: {unsafe}", result.stderr)
                self.assertEqual(list(shared.iterdir()), [child])
                self.assertEqual(list(child.iterdir()), [])
                self.assertEqual(list(sticky.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
