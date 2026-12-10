#!/usr/bin/env python3
"""Verify release signing proofs with no external network or release credentials."""

import argparse
from hashlib import sha256
import importlib.util
import json
import os
from pathlib import Path
import runpy
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]
import release_manifest
from release.sigstore import WORKFLOW
from release_proof_fixture import Authority, REPOSITORY as FIXTURE_REPOSITORY, canonical, trusted_root


TAG = "v1.2.3"
COMMIT = "a" * 40
NEXT_COMMIT = "b" * 40


def source_claims(tag, commit):
    return {10: "ASN1:UTF8String:" + "c" * 40, 12: f"ASN1:UTF8String:https://github.com/{FIXTURE_REPOSITORY}",
            13: f"ASN1:UTF8String:{commit}", 14: f"ASN1:UTF8String:refs/tags/{tag}",
            19: "ASN1:UTF8String:" + "d" * 40, 20: "ASN1:UTF8String:push"}


class MaintainerProofTests(unittest.TestCase):
    tag = "rehearsal-linux-007"

    @classmethod
    def setUpClass(cls):
        scratch = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="proof-ca-")))
        cls.old = Authority(scratch / "old-ca")
        cls.new = Authority(scratch / "new-ca")

    def setUp(self):
        spec = importlib.util.spec_from_file_location("check_proofs", SCRIPTS / "release/check-proofs.py")
        self.checker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.checker)
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="proof-")))
        self.root = self.work / "test-trusted-root.json"
        self.root.write_bytes(trusted_root(self.old))
        self.enterContext(patch.multiple(self.checker, REPOSITORY=FIXTURE_REPOSITORY,
                                         ROOT=self.root, ROOT_SHA256=sha256(self.root.read_bytes()).hexdigest()))
        self.docs = self.work / "documents"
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

    def bundle(self, key, *, tag=None, authority=None, **changes):
        tag = tag or self.tag
        opts = {"workflow": WORKFLOW, "fulcio_claims": source_claims(tag, COMMIT)} | changes
        return (authority or self.old).bundle(self.data[key], tag, **opts)

    def write_set(self, tag=None):
        for key, (name, _) in self.records.items():
            (self.docs / name).write_bytes(self.data[key])
            self.proof(key).write_bytes(canonical(self.bundle(key, tag=tag)))

    def proof(self, key):
        return self.docs / self.checker.proof_name(self.records[key][0])

    def publish(self, mode="rehearse", tag=None, **overrides):
        env = self.approved | dict(MODE=mode, TAG=tag or self.tag, VERSION=TAG[1:], SOURCE_SHA=COMMIT,
                                   GITHUB_OUTPUT=str(self.work / "outputs")) | overrides
        self.checker.publish(self.work, env)

    def refused(self, message, **overrides):
        with self.assertRaisesRegex(ValueError, message):
            self.publish(**overrides)
        self.assertFalse((self.work / "verified").exists())
        self.assertFalse((self.work / "outputs").exists())
        self.assertFalse((self.work / "package-checksums.txt").exists())

    def test_verified_handoff_has_four_bundles_and_six_distinct_package_checksums(self):
        self.write_set()
        self.publish()
        files = self.work / "verified"
        self.assertEqual(set(files.iterdir()), {files / self.proof(key).name for key in self.records})
        hashes = []
        for key in self.records:
            signed = self.proof(key).read_bytes()
            self.assertEqual((files / self.proof(key).name).read_bytes(), signed)
            hashes.append(f"{key}-proof-sha={sha256(signed).hexdigest()}")
        subjects = self.work / "package-checksums.txt"
        self.assertCountEqual((self.work / "outputs").read_text().splitlines(), hashes + [f"subject-checksums={subjects}"])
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
                                         ROOT=self.root, ROOT_SHA256=sha256(self.root.read_bytes()).hexdigest()))

        def signed(data, env, *, tag=None):
            tag = tag or env["TAG"]
            commit = env["SOURCE_SHA"]
            return canonical(self.old.bundle(data, tag, commit=commit, workflow=WORKFLOW,
                                             fulcio_claims=source_claims(tag, commit)))

        draft.stage_handoffs(sign=signed)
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
        draft.refused("could not be verified")

    def test_published_v1_2_0_proofs_require_the_exact_tag_and_bytes(self):
        verify_blob = self.checker.verify_blob
        root = SCRIPTS / "release/sigstore-trusted-root.json"
        for arch in ("x86_64", "aarch64"):
            manifest = SCRIPTS / "fixtures/production-v1.2.0" / release_manifest.manifest_name("1.2.0", arch)
            bundle = manifest.with_name(manifest.name + ".sigstore.json")
            commit = json.loads(manifest.read_bytes())["commit"]
            with self.subTest(manifest=manifest.name):
                verify_blob(manifest, bundle, "v1.2.0", root, commit=commit)
                with self.assertRaisesRegex(ValueError, "could not be verified"):
                    verify_blob(manifest, bundle, "v1.2.1", root, commit=commit)
                altered = self.work / manifest.name
                altered.write_bytes(manifest.read_bytes() + b"\n")
                with self.assertRaisesRegex(ValueError, "could not be verified"):
                    verify_blob(altered, bundle, "v1.2.0", root, commit=commit)
                with patch.dict(os.environ, PATH=""), self.assertRaisesRegex(ValueError, "Cosign 3.1.6 on PATH"):
                    verify_blob(manifest, bundle, "v1.2.0", root, commit=commit)

    def test_rehearsal_and_production_claims_cannot_substitute_for_each_other(self):
        self.write_set()
        self.refused("could not be verified", mode="release", tag=TAG)
        self.refused("workspace version tag", mode="release")
        self.refused("workspace version tag", tag=TAG)
        self.write_set(TAG)
        self.refused("could not be verified")
        self.publish(mode="release", tag=TAG)

    def test_stale_pin_extra_file_changed_bytes_and_swapped_proofs_fail(self):
        self.write_set()
        with patch.object(self.checker, "ROOT_SHA256", "f" * 64):
            self.refused("does not match the reviewed SHA-256")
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


def offline_suite(test_args=()):
    cosign = shutil.which("cosign")
    if not cosign:
        sys.exit("The release proof tests need Cosign on PATH.")
    bwrap = shutil.which("bwrap")
    if not bwrap:
        sys.exit("The release proof tests need Bubblewrap (bwrap) on PATH.")
    with tempfile.TemporaryDirectory(prefix="proof-offline-", dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp:
        return run_sandbox(bwrap, Path(cosign).resolve(), tmp, test_args)


def run_sandbox(bwrap, cosign, tmp, test_args):
    suite_args = ["--offline-suite"]
    if test_args:
        suite_args.extend(["--", *test_args])
    result = subprocess.run(
        [bwrap, "--unshare-net", "--unshare-pid", "--new-session", "--die-with-parent",
         "--tmpfs", "/", "--ro-bind", "/usr", "/usr",
         "--ro-bind", "/etc", "/etc", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
         "--symlink", "usr/lib64", "/lib64", "--dev", "/dev", "--proc", "/proc", "--dir", "/tmp",
         "--ro-bind", SCRIPTS, "/scripts", "--ro-bind", cosign, "/tools/cosign",
         "--bind", tmp, "/var/tmp/proof", "--clearenv", "--setenv", "PATH", "/tools:/usr/bin:/bin",
         "--setenv", "HOME", "/var/tmp/proof", "--setenv", "TMPDIR", "/var/tmp/proof",
         "--chdir", "/var/tmp/proof", "--", "/usr/bin/python3", "-I", "-B", f"/scripts/{Path(__file__).name}",
         *suite_args],
        stdin=subprocess.DEVNULL,
    )
    return result.returncode


def run_suite(test_args=()):
    if any(name != "lo" for _, name in socket.if_nameindex()):
        sys.exit("The release proof sandbox has an external network interface. "
                 "Run the tests with Bubblewrap network isolation enabled.")
    result = unittest.main(argv=[sys.argv[0], *test_args], verbosity=2, exit=False).result
    return 0 if result.wasSuccessful() and result.testsRun > 0 and not result.skipped else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     epilog="Pass unittest names or options to select tests. Use -- --help "
                                            "for unittest options.")
    parser.add_argument("--offline-suite", action="store_true", help=argparse.SUPPRESS)
    args, test_args = parser.parse_known_args()
    if "--" in test_args:
        test_args.remove("--")
    if args.offline_suite:
        sys.exit(run_suite(test_args))
    sys.exit(offline_suite(test_args))
