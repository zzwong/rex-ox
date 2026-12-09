#!/usr/bin/env python3
"""Check the committed installer, certificate claim selection and download policy."""

from contextlib import nullcontext, redirect_stdout
from datetime import datetime, timezone
from hashlib import sha256
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_discovery_trust as discovery
from release_install_status import no_package
import release_verify as verify

TAG = "v9.0.1"
COMMIT = "a" * 40


class ReviewWindow:
    @staticmethod
    def now(tz):
        return datetime(2027, 5, 31, tzinfo=tz)


class BootstrapTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory(
            prefix="installer-test-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        self.installer = SCRIPTS / "install-release.sh"

    def load_installer(self):
        load = runpy.run_path(SCRIPTS / "release/test-rehearsal-bootstrap.py")["load_installer"]
        with patch.dict(sys.modules):
            return load(self.installer.read_bytes())

    def test_reproducible_committed_bytes_and_no_output_clobber(self):
        command = [sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", "--production"]
        outputs = [self.directory / name for name in ("one.sh", "two.sh")]
        for output in outputs:
            subprocess.run([*command, output], check=True)
            subprocess.run(["sh", "-n", output], check=True)
            self.assertEqual(output.read_bytes(), self.installer.read_bytes())
        result = subprocess.run([*command, outputs[0]], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(outputs[0].read_bytes(), outputs[1].read_bytes())

    def test_production_render_requires_the_exact_tag_signer_in_the_discovery_policy(self):
        maker = runpy.run_path(SCRIPTS / "make-release-installer.py")
        sources = self.directory / "sources"
        (sources / "release").mkdir(parents=True)
        for name in ("install-release.in.sh", "release/sigstore-trusted-root.json"):
            (sources / name).write_bytes((SCRIPTS / name).read_bytes())
        canonical = json.loads((SCRIPTS / "release/sigstore-discovery-v1.json").read_bytes())
        for changes in ({}, {"repository": "release-fixture/rex-ox"}, {"workflow": ".github/workflows/other.yml"},
                        {"issuer": "https://issuer.example.invalid"}, {"ref_rule": "refs/heads/*"}):
            with self.subTest(changes=changes):
                data = (json.dumps(canonical | changes, sort_keys=True, indent=2) + "\n").encode()
                (sources / "release/sigstore-discovery-v1.json").write_bytes(data)
                binding = maker["PRODUCTION_DISCOVERY_BINDING"] | {"policy_sha256": sha256(data).hexdigest()}
                with patch.dict(maker["production_installer"].__globals__,
                                SCRIPTS=sources, PRODUCTION_DISCOVERY_BINDING=binding):
                    if not changes:
                        self.assertTrue(maker["production_installer"]().startswith(b"#!/bin/sh"))
                        continue
                    with self.assertRaisesRegex(ValueError, "does not name the exact-tag signing identity"):
                        maker["production_installer"]()

    def test_canonical_policy_pins_exact_production_authority(self):
        root = (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes()
        self.assertEqual(sha256(root).hexdigest(), verify.PRODUCTION_ROOT_SHA256)
        cutoff = runpy.run_path(SCRIPTS / "release/check-proofs.py")["ROOT_REVIEW_EXPIRES"].isoformat()
        self.assertEqual(verify.PRODUCTION_EXPIRES, cutoff)
        self.assertEqual(verify.PRODUCTION_EXPIRES, json.loads((SCRIPTS / "release/sigstore-discovery-v1.json").read_bytes())["expires"])
        model = {"schema": 1, "profile": "production", "expires": cutoff, "repository": "zzwong/rex-ox",
                 "workflows": [".github/workflows/release-linux.yml"], "tags": {TAG: COMMIT},
                 "trusted_root_sha256": verify.PRODUCTION_ROOT_SHA256}
        policy = verify.production_policy(TAG, COMMIT)
        self.assertEqual(policy, (json.dumps(model, sort_keys=True, indent=2) + "\n").encode())
        with patch.object(verify, "datetime", ReviewWindow):
            self.assertEqual(verify.sigstore_policy(policy, root), model)
            for changes in ({"workflows": [".github/workflows/other.yml"]}, {"repository": "release-fixture/rex-ox"},
                            {"tags": {"v1.0.0": COMMIT}}, {"tags": {TAG: COMMIT, "v9.0.2": "b" * 40}},
                            {"expires": "2030-01-01"}, {"trusted_root_sha256": sha256(b"substitute").hexdigest()}):
                with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, "verification policy is invalid"):
                    verify.sigstore_policy((json.dumps(model | changes, sort_keys=True, indent=2) + "\n").encode(), root)
            with self.assertRaisesRegex(ValueError, "verification policy is invalid"):
                verify.sigstore_policy(policy + b"\n", root)
        with patch.object(verify, "datetime") as clock:
            clock.now.return_value = datetime.fromisoformat(cutoff).replace(tzinfo=timezone.utc)
            with self.assertRaisesRegex(ValueError, f"expired on {cutoff} UTC.*installer from a newer release"):
                verify.sigstore_policy(policy, root)

    def test_direct_production_verification_refuses_at_cutoff(self):
        root = (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes()
        cutoff = verify.PRODUCTION_EXPIRES
        with patch.object(verify, "datetime") as clock, \
                patch.object(verify, "_require_blob_proof", side_effect=AssertionError("checked proof after expiry")):
            clock.now.return_value = datetime.fromisoformat(cutoff).replace(tzinfo=timezone.utc)
            with self.assertRaisesRegex(ValueError, f"expired on {cutoff} UTC"):
                verify.verify_sigstore_bytes(b"manifest", b"proof", None, root, Path("cosign"),
                                            version=TAG[1:], arch="x86_64")

    def test_production_commit_refuses_wrong_repo_or_ref(self):
        class UnrecognizedExtension:
            def __init__(self, value):
                self.value = value

        for repo, ref in ((verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}"),
                          ("release-fixture/rex-ox", f"refs/tags/{TAG}"),
                          (verify.PRODUCTION_REPOSITORY, "refs/tags/rehearsal-linux-9")):
            claims = {8: verify.GITHUB_ACTIONS_ISSUER, 11: "github-hosted", 12: f"https://github.com/{repo}",
                      13: COMMIT, 14: ref, 15: "1486766547", 17: "6979793"}
            cert = SimpleNamespace(extensions=[
                SimpleNamespace(oid=SimpleNamespace(dotted_string=f"{discovery.FULCIO_OID}.{oid}"),
                                value=UnrecognizedExtension(discovery._der_utf8(value))) for oid, value in claims.items()
            ])
            x509 = SimpleNamespace(load_der_x509_certificate=lambda _: cert, UnrecognizedExtension=UnrecognizedExtension,
                                   DuplicateExtension=ValueError, InvalidVersion=ValueError,
                                   UnsupportedGeneralNameType=ValueError)
            with self.subTest(repo=repo, ref=ref), patch.object(discovery, "_blob_leaf", return_value=b"leaf"), \
                    patch.object(discovery, "_x509_reader", return_value=x509):
                if (repo, ref) == (verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}"):
                    self.assertEqual(verify.production_commit(b"bundle", TAG), COMMIT)
                else:
                    with self.assertRaisesRegex(ValueError, verify.BUNDLE_ERROR):
                        verify.production_commit(b"bundle", TAG)

    def test_production_claim_is_read_only_after_cosign_authenticates_the_proof(self):
        root = (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes()
        events = []

        def cosign(*args, **options):
            events.append("verified")
            identity = f"https://github.com/zzwong/rex-ox/.github/workflows/release-linux.yml@refs/tags/{TAG}"
            self.assertEqual(tuple(options["identities"]), (identity,))

        def commit(*_):
            self.assertEqual(events, ["verified"])
            return COMMIT

        with patch.object(verify, "datetime", ReviewWindow), patch.object(verify, "_require_blob_proof"), \
                patch.object(verify, "_verify_blob_signature", side_effect=cosign) as signature, \
                patch.object(verify, "production_commit", side_effect=commit) as source, \
                patch.object(verify, "parse_manifest", return_value={"commit": COMMIT}) as parse:
            def verify_package():
                return verify.verify_sigstore_bytes(b"manifest", b"proof", None, root, Path("cosign"),
                                                    version=TAG[1:], arch="x86_64")

            self.assertEqual(verify_package(), {"commit": COMMIT})
            parse.assert_called_once_with(b"manifest", version=TAG[1:], arch="x86_64", commit=COMMIT)
            source.reset_mock()
            signature.side_effect = ValueError(verify.BUNDLE_ERROR)
            with self.assertRaisesRegex(ValueError, verify.BUNDLE_ERROR):
                verify_package()
            source.assert_not_called()

    def test_public_commands_refuse_invalid_modes_tags_and_pipes(self):
        env = {"PATH": os.defpath}  # Verification must not need a home or install roots.
        raw = self.installer.read_bytes()
        for invalid in (b"rehearsal-linux-", b"--enroll-installed", b"release_apply_update.py"):
            self.assertNotIn(invalid, raw)
        for args in ((), ("latest",), ("v01.0.1",), ("v1.0.0",), ("--update", "latest"), ("--update", "v1.0.0"),
                     ("--update", TAG, TAG), ("--rollback", TAG), ("--migrate",),
                     ("--verify-only", "latest", "/absent", "tar"), ("--verify-only", TAG, "/absent", "zip")):
            with self.subTest(args=args):
                result = subprocess.run(["sh", self.installer, *args], capture_output=True, text=True, env=env)
                self.assertNotEqual(result.returncode, 0)
                self.assertRegex(result.stderr, "exact release tag|source only|Usage:")
                self.assertNotIn("Traceback", result.stderr)
        expected = b"install-release: Download the installer to a file first, then run it with sh.\n"
        for shell in ("sh", "/bin/sh"):
            result = subprocess.run([shell], input=raw, capture_output=True, env=env)
            self.assertEqual((result.returncode, result.stderr), (1, expected))
        truncated = self.directory / "truncated.sh"
        truncated.write_bytes(raw.removesuffix(b"\nREX_OX_INSTALL_PYTHON\n"))
        result = subprocess.run(["sh", truncated, "--help"], capture_output=True, env=env)
        self.assertEqual((result.returncode, result.stderr), (1, expected))

    def test_local_verification_checks_directory_before_reading_files(self):
        shared = self.directory / "shared"
        shared.mkdir()
        shared.chmod(0o1777)
        private = shared / "private"
        private.mkdir(mode=0o700)
        self.assertEqual(verify.trusted_downloads_dir(private), private)
        symlink = self.directory / "symlink"
        symlink.symlink_to(self.directory)
        for directory, error in (("relative", "absolute directory"), (str(self.directory / ".."), "absolute directory"),
                                 (shared, "Unsafe download directory"), (symlink, "Unsafe download directory")):
            result = subprocess.run(["sh", self.installer, "--verify-only", TAG, directory, "rpm"],
                                    capture_output=True, text=True, env={"PATH": os.defpath})
            self.assertEqual(result.returncode, 1)
            self.assertIn(error, result.stderr)

    def test_download_checks_permissions_on_the_open_file(self):
        file = self.directory / "download"
        file.write_bytes(b"package bytes")
        file.chmod(0o664)
        with self.assertRaisesRegex(ValueError, "Unsafe download file"):
            verify._read_bounded(file, 32, "download", protected=True)
        file.chmod(0o600)
        self.assertEqual(verify._read_bounded(file, 32, "download", protected=True), b"package bytes")

    def test_offline_package_verification_does_not_check_rpm_or_deb_glibc(self):
        module = self.load_installer()
        for kind in ("rpm", "deb"):
            name = f"test.{kind}"
            asset = {"kind": kind, "name": name, "sha256": sha256(b"package bytes").hexdigest(), "min_glibc": "99.0"}
            (self.directory / name).write_bytes(b"package bytes")
            with self.subTest(kind=kind), patch.object(module, "host_arch", return_value="x86_64"), \
                    patch.object(module.verify, "pinned_cosign", return_value=nullcontext()), \
                    patch.object(module.verify, "_read_bounded", return_value=b"test bytes"), \
                    patch.object(module.verify, "verify_sigstore_bytes", return_value={"assets": [asset], "commit": COMMIT}), \
                    patch.object(module, "check_glibc", side_effect=AssertionError("unexpected glibc check")):
                with module.package(TAG, self.directory, kind, online=False) as (_, _, record, _, _, _):
                    self.assertEqual(record, asset)

    def test_offline_arm_verification_uses_only_arm_packages_and_manifests(self):
        module = self.load_installer()
        version = TAG[1:]
        scratch = self.directory / "scratch"
        scratch.mkdir(mode=0o700)
        proof = json.dumps({
            "mediaType": verify.BUNDLE_TYPE, "messageSignature": {}, "verificationMaterial": {
                "certificate": {}, "tlogEntries": [{
                    "kindVersion": {"kind": "hashedrekord", "version": "0.0.1"},
                    "inclusionProof": {"checkpoint": {"envelope": "fixture"}},
                    "inclusionPromise": {"signedEntryTimestamp": "fixture"},
                }],
            },
        }).encode()
        cases = (
            ("rpm", "aarch64", "x86_64", "rex-ox-9.0.1-linux-{}.manifest-v1.json", "rex-ox-9.0.1-1.{}.rpm"),
            ("deb", "arm64", "amd64", "rex-ox-9.0.1-linux-{}.deb-manifest-v1.json", "rex-ox_9.0.1-1_{}.deb"),
        )

        def write_fixture(kind, arch, metadata, filename):
            body = f"{arch} {kind} fixture".encode()
            digest = sha256(body).hexdigest()
            common = dict(version=version, arch=arch, commit=COMMIT, min_glibc="99.0")
            if kind == "rpm":
                signed = module.manifest.encode_manifest(**common, digests={"tar": "b" * 64, "rpm": digest})
            else:
                signed = module.manifest.encode_deb_manifest(**common, tar_sha256="b" * 64, sha256=digest)
            (self.directory / metadata).write_bytes(signed)
            (self.directory / (metadata + ".sigstore.json")).write_bytes(proof)
            (self.directory / filename).write_bytes(body)
            return signed

        with (patch.object(module.platform, "machine", return_value="aarch64"),
              patch.object(module.platform, "system", return_value="Linux"),
              patch.object(module.verify, "datetime", ReviewWindow),
              patch.object(module.verify, "pinned_cosign", return_value=nullcontext(scratch / "cosign")),
              patch.object(module.verify, "production_commit", return_value=COMMIT),
              patch.object(module.verify, "_verify_blob_signature") as authenticate,
              patch.object(module, "download", side_effect=AssertionError("unexpected download")),
              patch.object(module.ownership, "install_roots", side_effect=AssertionError("unexpected install roots")),
              patch.object(module, "check_glibc", side_effect=AssertionError("unexpected glibc check"))):
            for kind, arm, x86, metadata, filename in cases:
                with self.subTest(kind=kind):
                    args = ["--verify-only", TAG, str(self.directory), kind, "--snapshot-dir", str(scratch)]
                    foreign = write_fixture(kind, x86, metadata.format(x86), filename.format(x86))
                    authenticate.reset_mock()
                    with self.assertRaises(FileNotFoundError) as missing:
                        module.main(args)
                    self.assertEqual(Path(missing.exception.filename).name, metadata.format(arm))
                    authenticate.assert_not_called()

                    name = filename.format(arm)
                    signed = write_fixture(kind, arm, metadata.format(arm), name)
                    with redirect_stdout(StringIO()) as output:
                        module.main(args)
                    self.assertEqual(output.getvalue(), f"Verified {name}\n")
                    authenticate.assert_called_once()
                    self.assertEqual(authenticate.call_args.args[:2], (signed, proof))

                    manifest = self.directory / metadata.format(arm)
                    manifest.write_bytes(foreign)
                    with self.assertRaisesRegex(ValueError, "signed release details do not match"):
                        module.main(args)
                    manifest.write_bytes(signed)
                    (self.directory / name).write_bytes(b"changed package bytes")
                    with self.assertRaisesRegex(ValueError, "asset digest does not match"):
                        module.main(args)

    def test_strict_install_refuses_package_owned_native_paths(self):
        module = self.load_installer()
        status = module.status
        managed = module.generations.Install(self.directory / "bin", self.directory / "data")
        dpkg, rpm = self.directory / "dpkg", self.directory / "rpm"
        (dpkg / "info").mkdir(parents=True)
        rpm.mkdir()
        (rpm / "rpmdb.sqlite").write_bytes(b"synthetic database\n")
        dpkg_list = dpkg / "info/lab-file-owner.list"
        tools = {name: str(self.directory / "tools" / name) for name in ("dpkg-query", "rpm", "bwrap")}
        dpkg_query = (tools["dpkg-query"], "--admindir", dpkg, "-S", "--")
        rpm_query = (tools["bwrap"], "--die-with-parent", "--ro-bind", "/", "/", "--unshare-net", "--",
                     tools["rpm"], "--noplugins")

        def query(*args, tool_path):
            path = args[-1]
            if args == (*rpm_query, "--eval", "%{_dbpath}\n%{_db_backend}"):
                return subprocess.CompletedProcess(args, 0, os.fsencode(rpm) + b"\nsqlite\n", b"")
            if args[:-1] == dpkg_query:
                if manager == "dpkg" and path == owned:
                    return subprocess.CompletedProcess(args, 0, f"lab-file-owner: {path}\n".encode(), b"")
                diagnostic = f"dpkg-query: no path found matching pattern {path}"
            else:
                self.assertEqual(args[:-1], (*rpm_query, "--dbpath", rpm, "-qf", "--"))
                if manager == "rpm" and path == owned:
                    return subprocess.CompletedProcess(args, 0, b"lab-file-owner-1.0-1.noarch\n", b"")
                diagnostic = f"file {path} is not owned by any package"
            return subprocess.CompletedProcess(args, 1, b"", f"{diagnostic}\n".encode())

        with (patch.object(status.shutil, "which", side_effect=lambda name, **_: tools.get(name)),
              patch.object(status, "PACKAGE_DATABASES", {"dpkg": (dpkg,), "rpm": (rpm,)}),
              patch.object(status, "run_tool", side_effect=query),
              patch.object(module.Path, "samefile", autospec=True, return_value=True) as alias):
            for manager, path in (("dpkg", "/usr/bin/rex-gui"), ("dpkg", "/usr/bin/rex-tui"),
                                  ("rpm", "/usr/bin/rex-gui"), ("dpkg", "/bin/rex-gui")):
                with self.subTest(manager=manager, path=path):
                    owned = Path(path)
                    if manager == "dpkg":
                        (dpkg / "status").write_bytes(b"Package: lab-file-owner\nStatus: install ok installed\n")
                        dpkg_list.write_text(f"{owned}\n")
                    else:
                        (dpkg / "status").write_bytes(b"")
                        dpkg_list.unlink(missing_ok=True)
                    with self.assertRaises(ValueError) as refused:
                        module.require_empty(managed)
                    self.assertEqual(str(refused.exception), f"A system package owns {owned}. "
                                     "Check that package in your package manager before installing.")
            alias.assert_called_with(Path("/bin"), Path("/usr/bin"))
            alias.return_value = False
            module.require_empty(managed)
            owned = None
            alias.return_value = True
            module.require_empty(managed)

    def test_rpm_distinguishes_absent_paths_from_database_errors(self):
        name = Path("/example/bin/rex-gui")
        absent = b"error: file /example/bin/rex-gui: No such file or directory\n"
        self.assertTrue(no_package("rpm", name, subprocess.CompletedProcess([], 1, b"", absent)))
        self.assertFalse(no_package("rpm", name, subprocess.CompletedProcess([], 0, b"rex-ox-9.0.1\n", b"")))
        self.assertFalse(no_package("rpm", name, subprocess.CompletedProcess([], 1, b"", absent + b"database error\n")))
        self.assertFalse(no_package("rpm", name, subprocess.CompletedProcess([], 1, b"", b"error: cannot open Packages\n")))

    def test_download_bounds_redirect_hosts_and_timeout(self):
        module = self.load_installer()
        directory = self.directory
        tool = directory / "curl"
        tool.write_text('''#!/bin/sh
set -eu
[ "$1" = --disable ]
[ -z "${https_proxy:-}" ]
while [ "$1" != -- ]; do shift; done
case $2 in
    https://github.com/zzwong/rex-ox/releases/download/v9.0.1/timeout) exit 28 ;;
    https://github.com/zzwong/rex-ox/releases/download/v9.0.1/*)
        printf '302\\n%s' "$(/bin/cat redirect)" >&2 ;;
    https://release-assets.githubusercontent.com/*)
        printf '200\\n' >&2
        printf '%s' signed ;;
    *) exit 99 ;;
esac
''')
        tool.chmod(0o700)
        real_popen = subprocess.Popen

        def launch(*args, **kwargs):
            return real_popen(*args, cwd=directory, **kwargs)

        with patch.object(module.shutil, "which", return_value=tool), patch.object(
                module.subprocess, "Popen", side_effect=launch) as popen, patch.dict(
                    os.environ, https_proxy="https://proxy.example.invalid"):
            with self.assertRaisesRegex(ValueError, "stalled or timed out"):
                module.download(directory, TAG, "timeout", 10, "manifest")
            command = popen.call_args.args[0]
            self.assertEqual(command[command.index("--speed-time") + 1], "60")
            self.assertGreater(int(command[command.index("--max-time") + 1]), 180)
            for index, url in enumerate(("https://evil.example.invalid/file", "http://release-assets.githubusercontent.com/file",
                                         "https://release-assets.githubusercontent.com@evil.example.invalid/file",
                                         "https://release-assets.githubusercontent.com:443/file")):
                with self.subTest(url=url):
                    (directory / "redirect").write_text(url)
                    popen.reset_mock()
                    with self.assertRaisesRegex(ValueError, "Could not download"):
                        module.download(directory, TAG, f"wrong-{index}", 10, "manifest")
                    self.assertEqual(popen.call_count, 1)
            (directory / "redirect").write_text("https://release-assets.githubusercontent.com/file")
            self.assertEqual(module.download(directory, TAG, "good", 10, "manifest").read_bytes(), b"signed")
            with self.assertRaisesRegex(ValueError, "exceeds its size limit"):
                module.download(directory, TAG, "large", 3, "manifest")


if __name__ == "__main__":
    unittest.main()
