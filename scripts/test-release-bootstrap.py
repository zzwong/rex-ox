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
import ssl
import subprocess
import sys
import tempfile
from types import ModuleType
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_discovery_trust as discovery
from release_install_status import PackageQueries, Refusal, no_package, none_owned
import release_verify as verify

sys.path.insert(0, str(SCRIPTS / "fixtures"))
from release_proof_fixture import der, der_children

try:
    from cryptography import x509
except ImportError:
    x509 = None

TAG = "v9.0.1"
COMMIT = "a" * 40
# The x86_64 manifest proof leaf from the published v1.2.0 release.
LEAF = ssl.PEM_cert_to_DER_cert((SCRIPTS / "fixtures/release-v1.2.0-x86_64-leaf.pem").read_text())
LEAF_COMMIT = "767389215d757dc9a7ad7b90f809ca8655383c02"
FULCIO_PREFIX = bytes.fromhex("2b0601040183bf3001")  # 1.3.6.1.4.1.57264.1


def utf8(text):
    return der(0x0c, text.encode())


def claims(*, repo=verify.PRODUCTION_REPOSITORY, ref=f"refs/tags/{TAG}", commit=COMMIT):
    return {8: utf8(verify.GITHUB_ACTIONS_ISSUER), 11: utf8(verify.PRODUCTION_RUNNER_ENVIRONMENT),
            12: utf8(f"https://github.com/{repo}"), 13: utf8(commit), 14: utf8(ref),
            15: utf8(verify.PRODUCTION_REPOSITORY_ID), 17: utf8(verify.PRODUCTION_OWNER_ID)}


def extension(oid, value, *, flag=b""):
    return der(0x30, der(0x06, FULCIO_PREFIX + bytes((oid,))) + flag + der(0x04, value))


def certificate(values=None, *, extensions=None, wrapper=0xa3, version=None, unique_ids=b"", explicit_after=b"",
                tbs_after=b"", after=b""):
    """Re-encode the v1.2.0 leaf with other extensions. Neither reader checks its signature."""
    if extensions is None:
        extensions = [extension(oid, value) for oid, value in values.items() if value is not None]
    tbs, algorithm, signature = der_children(LEAF)
    old_version, *fields, _ = der_children(tbs)
    explicit = der(wrapper, der(0x30, b"".join(extensions)) + explicit_after)
    tbs = der(0x30, (version or old_version) + b"".join(fields) + unique_ids + explicit + tbs_after)
    return der(0x30, tbs + algorithm + signature + after)


# issuerUniqueID [1] and subjectUniqueID [2], each an implicitly tagged BIT STRING.
UNIQUE_IDS = der(0x81, b"\x00\x01") + der(0x82, b"\x00\x02")


def cryptography_claims(leaf):
    """The claims the certificate reader gave when it used the cryptography package."""
    cert = x509.load_der_x509_certificate(leaf)
    return {ext.oid.dotted_string: ext.value.value for ext in cert.extensions
            if isinstance(ext.value, x509.UnrecognizedExtension)}


class ReviewWindow:
    @staticmethod
    def now(tz):
        return datetime(2027, 5, 31, tzinfo=tz)


def load_installer(path):
    raw = path.read_bytes()
    marker, end = b"\n# REX_OX_INSTALL_CODE\n", b"\nREX_OX_INSTALL_PYTHON\n"
    if raw.count(marker) != 1 or raw.count(end) != 1 or not raw.endswith(end):
        raise ValueError("Expected the published installer code markers.")
    code = raw.split(marker, 1)[1].removesuffix(end)
    module = ModuleType("_rex_ox_test_installer")
    with patch.dict(sys.modules):
        exec(compile(code, "<release installer>", "exec"), module.__dict__)
    return module


class BootstrapTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory(
            prefix="installer-test-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        self.installer = SCRIPTS / "install-release.sh"

    def load_installer(self):
        return load_installer(self.installer)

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
        for repo, ref in ((verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}"),
                          ("release-fixture/rex-ox", f"refs/tags/{TAG}"),
                          (verify.PRODUCTION_REPOSITORY, "refs/tags/rehearsal-linux-9")):
            leaf = certificate(claims(repo=repo, ref=ref))
            with self.subTest(repo=repo, ref=ref), patch.object(discovery, "_blob_leaf", return_value=leaf):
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

    def test_help_prints_usage_and_the_source_only_refusal_writes_no_install_roots(self):
        home = self.directory / "home"
        home.mkdir()
        env = {"PATH": os.defpath, "HOME": str(home)}
        usage = subprocess.run(["sh", self.installer, "--help"], capture_output=True, text=True, env=env)
        self.assertIn("Usage: sh install-release.sh", usage.stdout)
        refusal = subprocess.run(["sh", self.installer, "v1.0.0"], capture_output=True, text=True, env=env)
        self.assertNotEqual(refusal.returncode, 0)
        self.assertIn("v1.0.0 is source only", refusal.stdout + refusal.stderr)
        self.assertFalse((home / ".local").exists())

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
            if args == (*rpm_query, "--eval", "%{_dbpath}\n%{_db_backend}"):
                return subprocess.CompletedProcess(args, 0, os.fsencode(rpm) + b"\nsqlite\n", b"")
            # Both tools answer each path in turn and exit nonzero if any has no owner.
            cut = len(args) - args[::-1].index("--")
            tool, paths = ("dpkg" if args[:cut] == dpkg_query else "rpm"), args[cut:]
            if tool == "rpm":
                self.assertEqual(args[:cut], (*rpm_query, "--dbpath", rpm, "-qf", "--"))
            found, missing = b"", b""
            for path in paths:
                if manager == tool and path == owned:
                    found += f"lab-file-owner: {path}\n".encode() if tool == "dpkg" else b"lab-file-owner-1.0-1.noarch\n"
                elif tool == "dpkg":
                    missing += f"dpkg-query: no path found matching pattern {path}\n".encode()
                else:
                    missing += f"file {path} is not owned by any package\n".encode()
            return subprocess.CompletedProcess(args, missing.count(b"\n"), found, missing)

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

    def test_one_query_answers_for_paths_no_package_owns(self):
        paths = [Path(f"/example/store/file-{n}") for n in range(40)]
        owned = paths[7]
        calls = []

        def query(*args, tool_path):
            calls.append(args)
            out = b"".join(b"lab-owner 1.0\n" for path in args[2:] if path == owned)
            err = b"".join(b"error: No package owns " + os.fsencode(path) + b"\n" for path in args[2:] if path != owned)
            return subprocess.CompletedProcess(args, err.count(b"\n"), out, err)

        def queries():
            result = object.__new__(PackageQueries)
            result.commands, result.owners = [("pacman", ("pacman", "--"))], {}
            return result

        with patch("release_install_status.run_tool", side_effect=query):
            owned = None
            queries().require_unowned(paths + paths[:3])
            self.assertEqual(len(calls), 1)

            # An owner, or any output the batch does not account for, needs a query per path.
            owned = paths[7]
            calls.clear()
            with self.assertRaises(Refusal) as refused:
                queries().require_unowned(paths)
            self.assertEqual((refused.exception.reason, len(calls)), ("mixed_ownership", 1 + 8))
            calls.clear()
            owned = None
            checker = queries()
            with patch("release_install_status.output_lines", side_effect=lambda result: [b"warning"] + [
                    line for stream in (result.stdout, result.stderr) for line in stream.splitlines()]):
                with self.assertRaises(Refusal) as refused:
                    checker.require_unowned(paths[:2])
            self.assertEqual((refused.exception.reason, len(calls)), ("package_database_unavailable", 2))
            self.assertEqual(checker.owners, {})

        for result in (subprocess.CompletedProcess([], 0, b"", b""), subprocess.CompletedProcess([], 2, b"", b"x\ny\n")):
            self.assertFalse(none_owned("pacman", paths[:2], result))
        both = b"".join(b"error: No package owns " + os.fsencode(path) + b"\n" for path in paths[:2])
        self.assertTrue(none_owned("pacman", paths[:2], subprocess.CompletedProcess([], 2, b"", both)))
        self.assertFalse(none_owned("pacman", paths[:2], subprocess.CompletedProcess([], 0, b"", both)))
        self.assertFalse(none_owned("pacman", paths[:2], subprocess.CompletedProcess([], 2, b"", both.replace(
            b"file-1", b"file-0"))))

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


def claim_cases():
    legacy = {1: verify.GITHUB_ACTIONS_ISSUER.encode(), 3: COMMIT.encode(),
              5: verify.PRODUCTION_REPOSITORY.encode(), 6: f"refs/tags/{TAG}".encode()}
    cases = {"modern claims": claims(), "modern and legacy claims": claims() | legacy,
             "other repository": claims(repo="release-fixture/rex-ox"), "other ref": claims(ref="refs/tags/v9.0.2"),
             "other commit": claims(commit="b" * 40), "uppercase commit": claims(commit="A" * 40),
             "short commit": claims(commit="a" * 39), "IA5String commit": claims() | {13: der(0x16, COMMIT.encode())},
             "trailing commit byte": claims() | {13: utf8(COMMIT) + b"\x00"}}
    for oid in (8, 11, 12, 13, 14, 15, 17):
        cases[f"missing .{oid}"] = claims() | {oid: None}
        cases[f"wrong .{oid}"] = claims() | {oid: utf8("wrong")}
    for oid, value in legacy.items():
        cases[f"wrong legacy .{oid}"] = claims() | {oid: value + b"x"}
        cases[f"DER legacy .{oid}"] = claims() | {oid: der(0x0c, value)}
    return cases


class CertificateClaimTests(unittest.TestCase):
    def test_reads_the_published_release_leaf(self):
        values = discovery._extension_values(LEAF)
        fulcio = {oid: value for oid, value in values.items() if oid.startswith(discovery.FULCIO_OID + ".")}
        self.assertEqual(len(fulcio), 23)
        self.assertEqual(values[f"{discovery.FULCIO_OID}.3"], LEAF_COMMIT.encode())
        self.assertEqual(values[f"{discovery.FULCIO_OID}.13"], utf8(LEAF_COMMIT))
        self.assertEqual(values[f"{discovery.FULCIO_OID}.14"], utf8("refs/tags/v1.2.0"))
        self.assertEqual(discovery._verified_source_commit(LEAF, verify.PRODUCTION_REPOSITORY, "refs/tags/v1.2.0"),
                         LEAF_COMMIT)
        for repo, ref in (("release-fixture/rex-ox", "refs/tags/v1.2.0"),
                          (verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}")):
            with self.subTest(repo=repo, ref=ref), self.assertRaisesRegex(ValueError, verify.BUNDLE_ERROR):
                discovery._verified_source_commit(LEAF, repo, ref)

    def test_claim_checks(self):
        accepted = {"modern claims": COMMIT, "modern and legacy claims": COMMIT, "other commit": "b" * 40}
        for label, values in claim_cases().items():
            leaf = certificate(values)
            with self.subTest(label):
                if label in accepted:
                    self.assertEqual(discovery._verified_source_commit(leaf, verify.PRODUCTION_REPOSITORY,
                                                                       f"refs/tags/{TAG}"), accepted[label])
                else:
                    with self.assertRaisesRegex(ValueError, verify.BUNDLE_ERROR):
                        discovery._verified_source_commit(leaf, verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}")
        # Other repositories do not have to carry the production IDs or runner environment.
        values = claims(repo="release-fixture/rex-ox") | {11: None, 15: None, 17: None}
        self.assertEqual(discovery._verified_source_commit(certificate(values), "release-fixture/rex-ox",
                                                           f"refs/tags/{TAG}"), COMMIT)
        self.assertEqual(discovery._verified_source_commit(certificate(claims(), unique_ids=UNIQUE_IDS),
                                                           verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}"), COMMIT)
        critical = [extension(oid, value, flag=der(0x01, b"\xff")) for oid, value in claims().items()]
        self.assertEqual(discovery._verified_source_commit(certificate(extensions=critical),
                                                           verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}"), COMMIT)

    def test_refuses_malformed_der(self):
        source = extension(13, utf8(COMMIT))
        key_usage = der(0x30, der(0x06, bytes.fromhex("551d0f")) + der(0x01, b"\xff") + der(0x04, b"\x03\x02\x07\x80"))
        long_form = bytes((0x30, 0x83)) + (len(LEAF) - 4).to_bytes(3, "big") + LEAF[4:]
        cases = {
            "empty": b"",
            "truncated": LEAF[:-1],
            "truncated header": LEAF[:3],
            "tag byte without a length": LEAF[:1],
            "extension list ending in a tag byte": certificate(extensions=[extension(13, utf8(COMMIT)), b"\x30"]),
            "trailing garbage": LEAF + b"\x00",
            "element after the signature": certificate(claims(), after=der(0x05, b"")),
            "element after the extensions": certificate(claims(), tbs_after=der(0x05, b"")),
            "element after the extension list": certificate(claims(), explicit_after=der(0x05, b"")),
            "unique IDs out of order": certificate(claims(), unique_ids=UNIQUE_IDS[4:] + UNIQUE_IDS[:4]),
            "element after an extension value": certificate(extensions=[der(0x30, source[2:] + der(0x05, b""))]),
            "indefinite length": b"\x30\x80" + LEAF[4:] + b"\x00\x00",
            "indefinite length at the end": b"\x30\x80",
            "zero-padded long form": long_form,
            "long form for a short length": certificate(extensions=[der(0x30, der(0x06, FULCIO_PREFIX + b"\x0d")
                                                                     + b"\x04\x81" + bytes((42,)) + utf8(COMMIT))]),
            "length past the end": LEAF[:2] + (len(LEAF) - 3).to_bytes(2, "big") + LEAF[4:],
            "extension past the end": certificate(extensions=[source[:1] + bytes((source[1] + 1,)) + source[2:]]),
            "oversized length": b"\x30\x84\xff\xff\xff\xff" + LEAF[4:],
            "duplicate claim": certificate(extensions=[source, extension(14, utf8(f"refs/tags/{TAG}")), source]),
            "duplicate key usage": certificate(extensions=[key_usage, source, key_usage]),
            "set instead of sequence": b"\x31" + LEAF[1:],
            "extensions under the wrong tag": certificate(claims(), wrapper=0xa2),
            "value not an OCTET STRING": certificate(extensions=[der(0x30, der(0x06, FULCIO_PREFIX + b"\x0d")
                                                                      + utf8(COMMIT))]),
            "identifier not an OID": certificate(extensions=[der(0x30, der(0x04, FULCIO_PREFIX + b"\x0d")
                                                                  + der(0x04, utf8(COMMIT)))]),
            "padded OID": certificate(extensions=[der(0x30, der(0x06, FULCIO_PREFIX + b"\x80\x0d")
                                                       + der(0x04, utf8(COMMIT)))]),
            "unterminated OID": certificate(extensions=[der(0x30, der(0x06, FULCIO_PREFIX + b"\x8d")
                                                             + der(0x04, utf8(COMMIT)))]),
            "explicit false critical flag": certificate(extensions=[extension(13, utf8(COMMIT),
                                                                              flag=der(0x01, b"\x00"))]),
            "non-DER true critical flag": certificate(extensions=[extension(13, utf8(COMMIT),
                                                                            flag=der(0x01, b"\x01"))]),
            "version 1 certificate": certificate(claims(), version=der(0xa0, der(0x02, b"\x00"))),
        }
        for label, leaf in cases.items():
            with self.subTest(label):
                with self.assertRaises(ValueError):
                    discovery._extension_values(leaf)
                with self.assertRaisesRegex(ValueError, verify.BUNDLE_ERROR):
                    discovery._verified_source_commit(leaf, verify.PRODUCTION_REPOSITORY, f"refs/tags/{TAG}")
                if x509 is not None:
                    with self.assertRaises((ValueError, x509.DuplicateExtension)):
                        cryptography_claims(leaf)

    def test_damaged_leaf_raises_only_value_error(self):
        # _verified_source_commit maps only ValueError and KeyError to a refusal.
        damaged = [LEAF[:size] for size in range(len(LEAF))]
        damaged += [LEAF[:i] + bytes((value,)) + LEAF[i + 1:] for i in range(len(LEAF)) for value in (0x00, 0x80, 0xff)]
        for leaf in damaged:
            try:
                discovery._extension_values(leaf)
            except ValueError:
                pass

    @unittest.skipIf(x509 is None, "needs the Python cryptography package")
    def test_matches_the_cryptography_reader(self):
        leaves = {"published v1.2.0 leaf": (LEAF, "refs/tags/v1.2.0")}
        leaves |= {label: (certificate(values), f"refs/tags/{TAG}") for label, values in claim_cases().items()}
        leaves["unique IDs"] = (certificate(claims(), unique_ids=UNIQUE_IDS), f"refs/tags/{TAG}")
        for label, (leaf, ref) in leaves.items():
            with self.subTest(label):
                old = cryptography_claims(leaf)
                new = discovery._extension_values(leaf)
                self.assertEqual({oid: new[oid] for oid in old}, old)
                self.assertEqual({oid for oid in new if oid.startswith(discovery.FULCIO_OID + ".")},
                                 {oid for oid in old if oid.startswith(discovery.FULCIO_OID + ".")})
                outcomes = []
                for reader in (cryptography_claims, discovery._extension_values):
                    with patch.object(discovery, "_extension_values", reader):
                        try:
                            outcomes.append(discovery._verified_source_commit(leaf, verify.PRODUCTION_REPOSITORY, ref))
                        except ValueError as error:
                            outcomes.append(str(error))
                self.assertEqual(outcomes[0], outcomes[1])


if __name__ == "__main__":
    unittest.main()
