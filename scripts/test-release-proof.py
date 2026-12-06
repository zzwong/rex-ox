#!/usr/bin/env python3
"""Verify disposable Sigstore releases with no external network or release credentials."""

from hashlib import sha256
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
from release_discovery_proof_tests import DiscoveryCases
from release_proof_fixture import Authority, canonical, trusted_root


legacy = runpy.run_path(str(SCRIPTS / "test-signed-install.py"))
generations = runpy.run_path(str(SCRIPTS / "test-release-generations.py"))
TAG = "v1.2.3"
NEXT_TAG = "v1.2.4"
COMMIT = "a" * 40
NEXT_COMMIT = "b" * 40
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
        cls.clients = {}
        source = generations["CLIENT"].replace("#include <stdio.h>", "#include <stdio.h>\n#include <stdlib.h>")
        source = source.replace('printf("%s %s', '''const char *marker = getenv("REX_TEST_VERSION");
        if (marker) fclose(fopen(marker, "a"));
        printf("%s %s''')
        for tag, commit in ((TAG, COMMIT), (NEXT_TAG, NEXT_COMMIT)):
            executable = cls.scratch / tag
            subprocess.run(["cc", "-x", "c", "-", f'-DVERSION="{tag[1:]}"', f'-DCOMMIT="{commit}"',
                            "-DFAIL=0", "-o", executable], input=source, text=True, check=True)
            cls.clients[tag] = executable.read_bytes()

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

    def render(self, policy, root, name="sigstore.sh", *, enroll=False, discovery=None, status_helper=None):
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
        result = subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", *flags,
                                 "--sigstore-policy", policy, "--trusted-root", root, output],
                                env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        script = output.read_text()
        marker = "\n\nRELEASES = "
        self.assertEqual(script.count(marker), 1)
        output.write_text(script.replace(marker, "\n" + STAGE_HOOK + marker))
        return output

    def release(self, *, tag=TAG, arch=ARCH, authority=None, changes=None, name=None, raw=None,
                certificate_tag=None, change_payload=None, **claims):
        version = tag[1:]
        basename = f"rex-ox-{version}-linux-{arch}"
        archive = self.f.release / f"{basename}.tar.gz"
        files = legacy["PAYLOAD_FIXTURE"](arch)
        if arch == ARCH:
            for client in ("rex-gui", "rex-tui"):
                files[f"bin/{client}"] = (0o755, self.clients[tag])
        if change_payload is not None:
            change_payload(files)
        generations["write_asset"](archive, basename, files)
        assets = [{"kind": "tar", "name": name or archive.name, "sha256": sha256(archive.read_bytes()).hexdigest(),
                   "min_glibc": "2.17"}]
        if arch == ARCH:
            assets.append({"kind": "rpm", "name": f"rex-ox-{version}-1.{arch}.rpm", "sha256": "c" * 64,
                           "min_glibc": "2.17"})
        commit = PROFILE["tags"][tag]
        doc = {"schema": 1, "product": "rex-ox", "version": version, "commit": commit, "arch": arch, "assets": assets}
        data = raw or canonical(dict(doc, **(changes or {}))) + b"\n"
        manifest = self.f.release / f"{basename}.manifest-v1.json"
        manifest.write_bytes(data)
        bundle = manifest.with_suffix(".json.sigstore.json")
        bundle.write_bytes(canonical((authority or self.old).bundle(
            data, certificate_tag or tag, **({"commit": commit} | claims))))
        return manifest, bundle, archive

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

    def test_aarch64_manifest_and_payload_selection(self):
        installer = self.render(*self.policy())
        self.env["REX_TEST_ARCH"] = "aarch64"
        manifest, bundle, archive = self.release(arch="aarch64")
        result = self.run_install(installer, TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.f.assert_requests(manifest.name, bundle.name, archive.name)
        self.assertTrue(self.stage.exists())
        self.assertFalse(self.version_probe.exists())
        self.f.assert_installed(legacy["PAYLOAD_FIXTURE"]("aarch64"))

    def offline_verify(self, policy, root, manifest, bundle, archive):
        return subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "release_verify.py", TAG[1:], ARCH, "tar",
                               manifest, bundle, archive, "--sigstore-policy", policy, "--trusted-root", root],
                              env=self.env, capture_output=True, text=True)

    def test_offline_asset_command(self):
        manifest, bundle, archive = self.release()
        result = self.offline_verify(*self.policy(), manifest, bundle, archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Verified {archive.name}", result.stdout)
        self.assertEqual(list(self.f.root.glob("rex-ox-cosign-*")), [])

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
        for changed in ("missing proof", "missing timestamp", "proof path", "checkpoint", "SET", "signature", "duplicate"):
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
        self.reject(installer, "trust policy has expired")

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

    def test_renderer_rejects_unapproved_production_or_substituted_trust(self):
        policy, root = self.policy(profile="production", repository="zzwong/rex-ox")
        command = [sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", "--sigstore-policy", policy,
                   "--trusted-root", root, self.f.root / "unapproved.sh"]
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("have not approved", result.stderr)
        self.policy()
        root.write_bytes(trusted_root(self.new))
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("trust policy is invalid", result.stderr)


def offline_suite():
    cosign = shutil.which("cosign")
    if not cosign:
        sys.exit("The release proof tests need the pinned Cosign on PATH.")
    bwrap = shutil.which("bwrap")
    if not bwrap:
        sys.exit("The release proof tests need Bubblewrap (bwrap) on PATH.")
    # The fresh mount root gives the sandbox user ownership of the install's
    # parent directories. Only the test scratch is writable on the host.
    with tempfile.TemporaryDirectory(prefix="proof-offline-", dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp:
        dpkg = Path("/var/lib/dpkg")
        # A foreign dpkg executable may be installed without a populated database.
        if Path("/usr/bin/dpkg-query").exists() and (
                not (dpkg / "status").is_file() or not (dpkg / "status").stat().st_size):
            dpkg = Path(tmp) / "dpkg"
            (dpkg / "info").mkdir(parents=True)
            (dpkg / "status").write_text("Package: lab-example\nStatus: install ok installed\nArchitecture: all\n"
                                         "Version: 1\nMaintainer: Lab <lab@example.invalid>\n"
                                         "Description: Synthetic package\n")
            (dpkg / "info/lab-example.list").write_text("/lab-example\n")
        result = subprocess.run(
            [bwrap, "--unshare-net", "--die-with-parent", "--tmpfs", "/", "--ro-bind", "/usr", "/usr",
             "--ro-bind", "/etc", "/etc", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
             "--symlink", "usr/lib64", "/lib64", "--dev", "/dev", "--proc", "/proc", "--dir", "/tmp",
             "--ro-bind-try", dpkg, "/var/lib/dpkg", "--ro-bind-try", "/var/lib/rpm", "/var/lib/rpm",
             "--ro-bind-try", "/var/lib/pacman", "/var/lib/pacman",
             "--ro-bind", SCRIPTS, "/scripts", "--ro-bind", SCRIPTS.parent / "packaging", "/packaging",
             "--ro-bind", SCRIPTS.parent / "LICENSE", "/LICENSE", "--ro-bind", Path(cosign).resolve(), "/tools/cosign",
             "--bind", tmp, "/var/tmp/proof", "--clearenv", "--setenv", "PATH", "/tools:/usr/bin:/bin",
             "--setenv", "HOME", "/var/tmp/proof", "--setenv", "TMPDIR", "/var/tmp/proof",
             "--chdir", "/var/tmp/proof", "--", "/usr/bin/python3", "-I", "-B", f"/scripts/{Path(__file__).name}",
             "--offline-suite", *sys.argv[1:]],
        )
    return result.returncode


if __name__ == "__main__":
    if sys.argv[1:2] != ["--offline-suite"]:
        sys.exit(offline_suite())
    sys.argv.pop(1)
    if any(name != "lo" for _, name in socket.if_nameindex()):
        sys.exit("The release proof suite has an external network interface.")
    unittest.main(verbosity=2)
