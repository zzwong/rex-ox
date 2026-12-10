"""Offline discovery checks using the release proof suite's disposable trust."""

from dataclasses import replace
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
from unittest.mock import patch

from release_proof_fixture import REPOSITORY, canonical, fixture_discovery_trust, trusted_root


A, B = "v1.2.3", "v1.2.4"
A_COMMIT, B_COMMIT = "a" * 40, "b" * 40
ARCH = "x86_64"


PRODUCTION_VECTORS = Path(__file__).resolve().parent / "fixtures" / "production-v1.2.0"
PRODUCTION_TAG = "v1.2.0"
# The release workflow signed these from rehearsal-linux-7 for the 1.2.0 workspace version.
REHEARSAL_VECTORS = Path(__file__).resolve().parent / "fixtures" / "rehearsal-linux-7"
REHEARSAL_COMMIT = "767389215d757dc9a7ad7b90f809ca8655383c02"
REHEARSAL_POLICY = Path(__file__).resolve().parent / "fixtures" / "rehearsal-discovery-policy.json"


def production_trust():
    from release_discovery_trust import production_discovery_trust
    from release_status_bundle import production_inputs

    inputs = production_inputs()
    return production_discovery_trust(inputs["discovery-policy.json"], inputs["discovery-root.json"])


def production_vector(arch, vectors=PRODUCTION_VECTORS):
    name = f"rex-ox-{PRODUCTION_TAG[1:]}-linux-{arch}.manifest-v1.json"
    return (vectors / name).read_bytes(), (vectors / f"{name}.sigstore.json").read_bytes()


def rehearsal_trust(*, root=None, **changes):
    import release_rehearsal_trust  # noqa: F401  # Registers the signer, as a test helper rendering does.
    from release_discovery_trust import DiscoveryTrust

    policy = REHEARSAL_POLICY.read_bytes()
    if changes:
        policy = canonical(json.loads(policy) | changes)
    return DiscoveryTrust("rehearsal", policy, root or production_trust().trusted_root, sha256(policy).hexdigest())


class PolicyClock:
    """A date inside the committed policy's lifetime, so the public vectors do not expire."""

    @staticmethod
    def now(tz):
        return datetime(2026, 12, 1, tzinfo=tz)


def modern_claims():
    return {10: "ASN1:UTF8String:" + "c" * 40, 12: f"ASN1:UTF8String:https://github.com/{REPOSITORY}",
            13: "ASN1:UTF8String:" + B_COMMIT, 14: f"ASN1:UTF8String:refs/tags/{B}",
            19: "ASN1:UTF8String:" + "d" * 40, 20: "ASN1:UTF8String:push"}


class DiscoveryCases:
    def discovery_trust(self, **changes):
        return fixture_discovery_trust(self.old, **changes)

    def make_discovery_release(self, *, claims=None, **changes):
        manifest, proof, _ = self.release(tag=B, fulcio_claims=modern_claims() | (claims or {}), **changes)
        return manifest.read_bytes(), proof.read_bytes()

    def discover(self, manifest, proof, *, tag=B, arch=ARCH, trust=None):
        from release_discovery_trust import verify_discovered_release

        if trust is None:
            trust = self.discovery_trust()
        # Use the fixture's tools so missing/verifier replacements test the same
        # call as the positive control, without changing the outer suite PATH.
        with patch.dict(os.environ, {"PATH": self.env["PATH"]}):
            return verify_discovered_release(tag, arch, manifest, proof, trust=trust)

    def test_discover_tag_not_approved_for_bootstrap(self):
        from release_manifest import parse_manifest

        policy, root = self.policy(tags={A: A_COMMIT})
        installer = self.render(policy, root)
        result = self.run_install(installer)
        self.assertIn("exact release tag", result.stderr)
        self.assertEqual(self.f.requests(), [])
        manifest, bundle, archive = self.release()
        result = self.run_install(installer, A)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.f.assert_requests(manifest.name, bundle.name, archive.name)

        manifest, bundle, archive = self.release(tag=B, fulcio_claims=modern_claims())
        self.reject(installer, "exact release tag", tag=B)
        archive.unlink()
        before = self.f.tree()
        data = manifest.read_bytes()
        signed = parse_manifest(data, version=B[1:], arch=ARCH, commit=B_COMMIT)
        from release_discovery_trust import DISCOVERY_POLICY_ID, discovery_policy_identity

        trust = self.discovery_trust()
        release = self.discover(data, bundle.read_bytes(), trust=trust)
        self.assertEqual((release.tag, release.arch, release.commit), (B, ARCH, signed["commit"]))
        self.assertEqual(release.manifest_sha256, sha256(data).hexdigest())
        tarball = signed["assets"][0]
        self.assertEqual(release.asset_name, tarball["name"])
        self.assertEqual(release.tarball_sha256, tarball["sha256"])
        self.assertEqual(release.min_glibc, "2.17")
        self.assertEqual(release.policy, discovery_policy_identity(trust))
        self.assertEqual((release.policy.policy_id, release.policy.profile, release.policy.policy_sha256),
                         (DISCOVERY_POLICY_ID, "test", trust.approved_policy_sha256))
        self.assertEqual(self.f.requests(), [])
        self.assertFalse(self.stage.exists() or self.version_probe.exists())
        self.assertEqual(self.f.tree(), before)

    def test_discovery_snapshots_ignore_unsafe_tmpdir(self):
        shared = self.f.root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        unsafe = shared / "temp"
        unsafe.mkdir(mode=0o700)
        data, proof = self.make_discovery_release()
        trust = self.discovery_trust()
        run = subprocess.run
        observed = []

        def check_paths(args, *, cwd, **kwargs):
            for directory in (Path(args[0]).parent, cwd):
                observed.append(directory)
                with self.subTest(snapshot=directory.name):
                    self.assertEqual(directory.parent, Path("/var/tmp"))
                    self.assertEqual(stat.S_IMODE(directory.stat().st_mode), 0o700)
            return run(args, cwd=cwd, **kwargs)

        with patch.dict(os.environ, {"TMPDIR": str(unsafe)}), patch("release_verify.subprocess.run", side_effect=check_paths):
            self.assertEqual(self.discover(data, proof, trust=trust).commit, B_COMMIT)
        self.assertEqual(len(observed), 2)
        self.assertFalse(any(path.exists() for path in observed))

    def test_discovery_policy_cannot_bootstrap_or_verify_an_archive(self):
        trust = self.discovery_trust()
        policy, root = self.f.root / "discovery.json", self.f.root / "root.json"
        policy.write_bytes(trust.policy)
        root.write_bytes(trust.trusted_root)
        manifest, bundle, archive = self.release()
        installer = self.f.root / "discovery.sh"
        renderer = Path(__file__).with_name("make-release-installer.py")
        result = subprocess.run([sys.executable, "-I", "-B", renderer, "--sigstore-policy", policy,
                                 "--trusted-root", root, installer], env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verification policy is invalid", result.stderr)
        self.assertFalse(installer.exists())
        result = self.offline_verify(policy, root, manifest, bundle, archive)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verification policy is invalid", result.stderr)
        self.assertEqual(self.f.requests(), [])

    def test_discovery_rejects_wrong_signer_repository_ref_and_issuer(self):
        cases = {
            "generic identity": {"workflow": "any-workflow.yml"},
            "workflow": {"workflow": ".github/workflows/other.yml"},
            "wrong repository": {"repo": "release-fixture/other"},
            "fork": {"repo": "another-fixture/rex-ox"},
            "source repository": {"claims": {12: "ASN1:UTF8String:https://github.com/another-fixture/rex-ox"}},
            "legacy source repository": {"source_repo": "release-fixture/other"},
            "branch": {"claims": {14: "ASN1:UTF8String:refs/heads/main"}},
            "legacy branch": {"source_ref": "refs/heads/main"},
            "wrong tag in SAN": {"certificate_tag": A, "source_ref": f"refs/tags/{B}"},
            "wrong tag in claim": {"claims": {14: f"ASN1:UTF8String:refs/tags/{A}"}},
            "issuer": {"issuer": "https://issuer.example.invalid"},
            "legacy issuer": {"claims": {1: "DER:666f726569676e"}},
        }
        for label, changes in cases.items():
            with self.subTest(label=label):
                with self.assertRaisesRegex(ValueError, "proof could not be verified"):
                    self.discover(*self.make_discovery_release(**changes))

    def test_discovery_requires_exact_numeric_tag_and_target(self):
        data, proof = self.make_discovery_release()
        for tag in (None, "1.2.4", "v1.2.4-rc.1", "v1.2.4+build", "v1.2.04", "v1.2.４", "v1.2.4\n",
                    "refs/tags/v1.2.4", "latest"):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "exact numeric release tag"):
                self.discover(data, proof, tag=tag)
        with self.assertRaisesRegex(ValueError, "supported Linux architecture"):
            self.discover(data, proof, arch="i686")
        with self.assertRaisesRegex(ValueError, "signed release details do not match"):
            self.discover(data, proof, arch="aarch64")
        arm = self.discover(*self.make_discovery_release(arch="aarch64"), arch="aarch64")
        self.assertEqual(arm.asset_name, "rex-ox-1.2.4-linux-aarch64.tar.gz")

    def test_discovery_checks_source_digest_not_workflow_definition(self):
        # BuildSignerDigest (.10) and BuildConfigDigest (.19) can both differ from the source digest.
        for claims in ({}, {3: None, 5: None, 6: None},
                       {10: "ASN1:UTF8String:" + A_COMMIT}, {19: "ASN1:UTF8String:" + A_COMMIT}):
            with self.subTest(claims=claims):
                self.assertEqual(self.discover(*self.make_discovery_release(claims=claims)).commit, B_COMMIT)
        with self.assertRaisesRegex(ValueError, "signed release details do not match"):
            self.discover(*self.make_discovery_release(claims={3: None, 13: "ASN1:UTF8String:" + A_COMMIT,
                                                             10: "ASN1:UTF8String:" + B_COMMIT,
                                                             19: "ASN1:UTF8String:" + B_COMMIT}))
        # A manifest claiming the build signer or workflow file digest also fails.
        for commit in ("c" * 40, "d" * 40):
            with self.subTest(manifest_commit=commit), self.assertRaisesRegex(ValueError, "signed release details"):
                self.discover(*self.make_discovery_release(changes={"commit": commit}))

    def test_discovery_rejects_absent_conflicting_duplicate_and_malformed_claims(self):
        cases = {
            "source digest absent": {13: None},
            "source repo absent": {12: None},
            "source ref absent": {14: None},
            "legacy conflict": {3: "DER:" + A_COMMIT.encode().hex()},
            "truncated DER": {13: "DER:0c28" + (b"b" * 39).hex()},
            "short digest": {13: "ASN1:UTF8String:" + "b" * 39},
            "uppercase digest": {13: "ASN1:UTF8String:" + "B" * 40},
            "trailing DER": {13: "DER:0c28" + B_COMMIT.encode().hex() + "00"},
            "not UTF8String": {13: "ASN1:IA5String:" + B_COMMIT},
        }
        for label, claims in cases.items():
            with self.subTest(label=label):
                with self.assertRaisesRegex(ValueError, "proof could not be verified"):
                    self.discover(*self.make_discovery_release(claims=claims))

        from base64 import b64decode
        from release_discovery_trust import _extension_values

        data, proof = self.make_discovery_release(duplicate=True)
        leaf = b64decode(json.loads(proof)["verificationMaterial"]["certificate"]["rawBytes"])
        with self.assertRaises(ValueError):
            _extension_values(leaf)
        with self.assertRaisesRegex(ValueError, "proof could not be verified"):
            self.discover(data, proof)

    def test_discovery_rejects_swapped_leaf_and_changed_manifest_bytes(self):
        data, proof = self.make_discovery_release()
        other = self.old.bundle(data, B, commit=B_COMMIT, fulcio_claims=modern_claims())
        self.assertEqual(self.discover(data, canonical(other)).commit, B_COMMIT)
        tampered = json.loads(proof)
        tampered["verificationMaterial"]["certificate"] = other["verificationMaterial"]["certificate"]
        for manifest, bundle in ((data, canonical(tampered)), (data + b"\n", proof)):
            with self.assertRaisesRegex(ValueError, "proof could not be verified"):
                self.discover(manifest, bundle)

    def test_discovery_bounds_manifest_and_bundle_and_refuses_ambiguous_leaf(self):
        from release_manifest import MAX_BYTES
        from release_verify import MAX_BUNDLE_BYTES

        data, proof = self.make_discovery_release()
        changed = json.loads(proof)
        cert = changed["verificationMaterial"]["certificate"]
        cert["raw_bytes"] = cert["rawBytes"]
        for label, manifest, bundle in (("empty manifest", b"", proof), ("large manifest", b" " * (MAX_BYTES + 1), proof),
                                        ("empty proof", data, b""), ("large proof", data, b" " * (MAX_BUNDLE_BYTES + 1)),
                                        ("truncated proof", data, proof[:-1]), ("leaf alias", data, canonical(changed))):
            with self.subTest(label=label), self.assertRaisesRegex(ValueError, "proof could not be verified"):
                self.discover(manifest, bundle)

    def test_discovery_requires_pinned_chain_logs_time_and_checkpoint(self):
        for label, changes in {"root": {"authority": self.new}, "log": {"log": self.new},
                               "before": {"signed": 1703980800}, "after": {"signed": 1704326400}}.items():
            with self.subTest(label=label), self.assertRaisesRegex(ValueError, "proof could not be verified"):
                self.discover(*self.make_discovery_release(**changes))
        data, proof = self.make_discovery_release()  # The valid fixture leaf expired in 2024.
        for part in ("promise", "signed time", "checkpoint", "proof", "SCT"):
            with self.subTest(part=part):
                bundle = json.loads(proof)
                entry, = bundle["verificationMaterial"]["tlogEntries"]
                if part == "promise":
                    del entry["inclusionPromise"]
                elif part == "signed time":
                    entry["integratedTime"] = str(int(entry["integratedTime"]) + 1)
                elif part == "checkpoint":
                    note = entry["inclusionProof"]["checkpoint"]
                    note["envelope"] = note["envelope"].replace(" - 123", " - 456")
                elif part == "proof":
                    del entry["inclusionProof"]
                else:
                    bundle = self.old.bundle(data, B, commit=B_COMMIT, fulcio_claims=modern_claims(), sct=False)
                with self.assertRaisesRegex(ValueError, "proof could not be verified"):
                    self.discover(data, canonical(bundle))

    def test_discovery_no_openssh_fallback_or_unpinned_cosign(self):
        manifest, proof, _ = self.release(tag=B, fulcio_claims=modern_claims())
        self.f.sign(manifest)
        with self.assertRaisesRegex(ValueError, "proof could not be verified"):
            self.discover(manifest.read_bytes(), manifest.with_suffix(".json.sig").read_bytes())
        (self.f.tools / "cosign").unlink()
        for wrong in (False, True):
            with self.subTest(wrong=wrong):
                if wrong:
                    self.f.stub("cosign", f'touch "{self.version_probe}"\nprintf "Verified OK\n"\n')
                with self.assertRaisesRegex(ValueError, "needs Cosign 3.1.6"):
                    self.discover(manifest.read_bytes(), proof.read_bytes())
                self.assertFalse(self.version_probe.exists())

    def test_discovery_requires_approved_unexpired_policy_and_root(self):
        data, proof = self.make_discovery_release()
        trust = self.discovery_trust()
        for changes in ({"purpose": "bootstrap"}, {"expires": "2035-02-30"}, {"ref_rule": "refs/*"},
                        {"repository": "release-fixture/*"}, {"issuer": "https://issuer.example.invalid"},
                        {"workflow": ".github/workflows/*.yml"}):
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, "can't verify updates for this copy"):
                self.discover(data, proof, trust=self.discovery_trust(**changes))
        for replacement in (replace(trust, trusted_root=trusted_root(self.new)), replace(trust, policy=trust.policy + b"\n")):
            with self.assertRaisesRegex(ValueError, "can't verify updates for this copy"):
                self.discover(data, proof, trust=replacement)
        with self.assertRaises(ValueError) as expired:
            self.discover(data, proof, trust=self.discovery_trust(expires=datetime.now(timezone.utc).date().isoformat()))
        # An old copy shows this in About long after its release, so it names
        # what the user can do rather than who to ask.
        self.assertEqual(str(expired.exception), "This copy is too old to verify updates. "
                                                 "Download a newer release of Rex Ox from its releases page.")

    def test_discovery_production_trust_cannot_be_replaced_at_runtime(self):
        data, proof = self.make_discovery_release()
        trust = self.discovery_trust()
        policy, root = self.f.root / "release-policy.json", self.f.root / "trusted-root.json"
        policy.write_bytes(trust.policy)
        root.write_bytes(trust.trusted_root)
        with patch.dict(os.environ, {"REX_OX_DISCOVERY_POLICY": str(policy), "REX_OX_DISCOVERY_ROOT": str(root),
                                     "COSIGN_TRUSTED_ROOT": str(root), "SIGSTORE_ROOT_FILE": str(root)}):
            for replacement in (replace(trust, profile="production"),
                                replace(production_trust(), trusted_root=trust.trusted_root)):
                with self.assertRaisesRegex(ValueError, "isn't set up to verify updates|can't verify updates for this copy"):
                    self.discover(data, proof, trust=replacement)
            # Fixture-signed proofs, including rehearsal-style ones, never pass the production trust.
            with self.assertRaisesRegex(ValueError, "proof could not be verified"):
                self.discover(data, proof, trust=production_trust())
            self.assertEqual(self.discover(data, proof, trust=trust).policy.profile, "test")
            untrusted = self.make_discovery_release(authority=self.new)
            root.write_bytes(trusted_root(self.new))
            with self.assertRaisesRegex(ValueError, "proof could not be verified"):
                self.discover(*untrusted, trust=trust)

    def test_public_release_proofs_pass_only_the_production_trust(self):
        import release_discovery_trust as discovery
        from release_enrollment import PRODUCTION_DISCOVERY_BINDING

        baseline = json.loads((Path(__file__).resolve().parent / "release/deb-baseline-v2.json").read_bytes())
        vectors = {arch: production_vector(arch) for arch in ("x86_64", "aarch64")}
        with patch.object(discovery, "datetime", PolicyClock):
            for (arch, (manifest, proof)), package in zip(vectors.items(), ("amd64", "arm64"), strict=True):
                with self.subTest(arch=arch):
                    release = discovery.verify_discovered_release(PRODUCTION_TAG, arch, manifest, proof,
                                                                  trust=production_trust())
                    self.assertEqual((release.commit, release.asset_name, release.tarball_sha256),
                                     (baseline["commit"], baseline[package]["tar"], baseline[package]["tar_sha256"]))
                    self.assertEqual(vars(release.policy), PRODUCTION_DISCOVERY_BINDING)
                    self.assertEqual(release.manifest_sha256, sha256(manifest).hexdigest())
            (x86, x86_proof), (arm, arm_proof) = vectors.values()
            for tag, arch, manifest, proof in (("v1.2.1", "x86_64", x86, x86_proof),
                                               (PRODUCTION_TAG, "x86_64", x86, arm_proof),
                                               (PRODUCTION_TAG, "x86_64", arm, arm_proof),
                                               (PRODUCTION_TAG, "x86_64", x86 + b" ", x86_proof)):
                with self.subTest(tag=tag, arch=arch), self.assertRaisesRegex(ValueError, "could not be verified|do not match"):
                    discovery.verify_discovered_release(tag, arch, manifest, proof, trust=production_trust())
            with self.assertRaisesRegex(ValueError, "exact numeric release tag"):
                discovery.verify_discovered_release("rehearsal-linux-1", "x86_64", x86, x86_proof,
                                                    trust=production_trust())
            # The fixture profile never accepts a public proof.
            with self.assertRaisesRegex(ValueError, "could not be verified"):
                discovery.verify_discovered_release(PRODUCTION_TAG, "x86_64", x86, x86_proof,
                                                    trust=self.discovery_trust())

    def test_rehearsal_proofs_pass_only_the_rehearsal_trust(self):
        import release_discovery_trust as discovery

        rehearsal = rehearsal_trust()
        vectors = {arch: production_vector(arch, REHEARSAL_VECTORS) for arch in ("x86_64", "aarch64")}
        public = production_vector("x86_64")
        with patch.object(discovery, "datetime", PolicyClock):
            for arch, (manifest, proof) in vectors.items():
                with self.subTest(arch=arch):
                    # The listing names the version tag; the proof names the rehearsal ref.
                    release = discovery.verify_discovered_release(PRODUCTION_TAG, arch, manifest, proof, trust=rehearsal)
                    signed = json.loads(manifest)
                    self.assertEqual((release.commit, release.tarball_sha256, release.manifest_sha256),
                                     (REHEARSAL_COMMIT, signed["assets"][0]["sha256"], sha256(manifest).hexdigest()))
                    # Installs enroll as test installs, bound to the rehearsal policy's digest.
                    self.assertEqual(vars(release.policy), {"policy_id": "sigstore-discovery-v1", "profile": "test",
                                                            "policy_sha256": sha256(rehearsal.policy).hexdigest()})
                    self.assertEqual(release.policy, discovery.discovery_policy_identity(rehearsal))
                    with self.assertRaisesRegex(ValueError, "could not be verified"):
                        discovery.verify_discovered_release(PRODUCTION_TAG, arch, manifest, proof,
                                                            trust=production_trust())
                    with self.assertRaisesRegex(ValueError, "could not be verified"):
                        discovery.verify_discovered_release(PRODUCTION_TAG, arch, manifest, proof,
                                                            trust=self.discovery_trust())
            x86, x86_proof = vectors["x86_64"]
            for tag, arch, manifest, proof in (("v1.2.1", "x86_64", x86, x86_proof),
                                               (PRODUCTION_TAG, "aarch64", x86, x86_proof),
                                               (PRODUCTION_TAG, "x86_64", x86 + b" ", x86_proof),
                                               (PRODUCTION_TAG, "x86_64", *public)):
                with self.subTest(tag=tag, arch=arch), self.assertRaisesRegex(ValueError, "could not be verified|do not match"):
                    discovery.verify_discovered_release(tag, arch, manifest, proof, trust=rehearsal)
            with self.assertRaisesRegex(ValueError, "exact numeric release tag"):
                discovery.verify_discovered_release("rehearsal-linux-7", "x86_64", x86, x86_proof, trust=rehearsal)

    def test_rehearsal_trust_takes_only_the_public_root_and_release_workflow(self):
        import release_discovery_trust as discovery

        # A fixture certificate with every rehearsal claim, from the disposable CA.
        claims = {12: "ASN1:UTF8String:https://github.com/zzwong/rex-ox",
                  14: "ASN1:UTF8String:refs/tags/rehearsal-linux-3"}
        forged = self.make_discovery_release(repo="zzwong/rex-ox", workflow=".github/workflows/release-linux.yml",
                                             certificate_tag="rehearsal-linux-3", claims=claims)
        fixture_root = self.discovery_trust().trusted_root
        with patch.object(discovery, "datetime", PolicyClock):
            with self.assertRaisesRegex(ValueError, "could not be verified"):
                self.discover(*forged, trust=rehearsal_trust())
            for changes in ({"trusted_root_sha256": sha256(fixture_root).hexdigest()},
                            {"workflow": ".github/workflows/sign-release.yml"}, {"repository": "release-fixture/rex-ox"},
                            {"ref_rule": "refs/tags/v*"}, {"profile": "test"}):
                root = fixture_root if "trusted_root_sha256" in changes else None
                with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, "can't verify updates for this copy"):
                    self.discover(*forged, trust=rehearsal_trust(root=root, **changes))
