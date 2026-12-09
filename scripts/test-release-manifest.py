#!/usr/bin/env python3
"""Exercise the release manifest codecs with offline handoff and verification fixtures."""

from contextlib import nullcontext, redirect_stdout
from copy import deepcopy
import hashlib
from io import StringIO
import json
from pathlib import Path
import resource
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_manifest
import release_verify


VERSION = "1.2.3"
LEGACY_ARM_VERSION = "1.1.0"
SHA = "a" * 40
X86 = "linux-x86_64"
ARM = "linux-aarch64"


class ReleaseManifestTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.output = self.root / "manifests"
        self.output.mkdir()

    def handoff(self, target, *, version=VERSION, glibc="2.39"):
        directory = self.root / "target" / "release-assets" / target
        directory.mkdir(parents=True)
        key = f"rex-ox-release-456-1-package-{SHA}-{target}"
        env = {
            "VERSION": version, "PACKAGE_TARGET": target, "PACKAGE_SHA": SHA,
            "GITHUB_EVENT_NAME": "push", "GITHUB_REF": f"refs/tags/v{version}",
            "GITHUB_RUN_ID": "456", "GITHUB_RUN_ATTEMPT": "2", "HANDOFF_KEY": key,
            "MATCHED_KEY": key, "CACHE_HIT": "true", "REQUIRES": f"glibc {glibc} or newer",
            "PRODUCER_RUN": "123", "PRODUCER_ATTEMPT": "3",
        }
        archive = f"rex-ox-{version}-{target}.tar.gz"
        sidecar = "SHA256SUMS" if target == X86 else "SHA256SUMS-aarch64"
        env["CHECKSUM"] = self.write_asset(directory, archive, sidecar, f"{target} tar fixture".encode("ascii"))
        if target == X86:
            rpm = f"rex-ox-{version}-1.x86_64.rpm"
            env["RPM_CHECKSUM"] = self.write_asset(directory, rpm, rpm + ".sha256", b"rpm fixture")
        return env

    @staticmethod
    def write_asset(directory, name, sidecar, data):
        (directory / name).write_bytes(data)
        checksum = f"{hashlib.sha256(data).hexdigest()}  {name}"
        (directory / sidecar).write_bytes((checksum + "\n").encode("ascii"))
        return checksum

    def run_script(self, env, script, *args, **kwargs):
        return subprocess.run([sys.executable, "-I", "-B", SCRIPTS / script, *args],
                              cwd=self.root, env=env, text=True, capture_output=True, **kwargs)

    def generate(self, env, output=None):
        return self.run_script(env, "release_manifest.py", output or self.output)

    def path(self, target, output=None, *, version=VERSION):
        return (output or self.output) / f"rex-ox-{version}-{target}.manifest-v1.json"

    def assets(self):
        return {path.relative_to(self.root): path.read_bytes()
                for path in (self.root / "target" / "release-assets").glob("*/*")}

    def test_x86_only_handoff_produces_manifest(self):
        env = self.handoff(X86)
        verified = self.run_script(env, "package-cache.py", "verify-handoff")
        self.assertEqual(verified.returncode, 0, verified.stderr)
        before = self.assets()
        result = self.generate(env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(self.output.iterdir()), [self.path(X86)])
        digests = {kind: env[key][:64] for kind, key in (("tar", "CHECKSUM"), ("rpm", "RPM_CHECKSUM"))}
        expected = f'''{{
  "arch": "x86_64",
  "assets": [
    {{
      "kind": "tar",
      "min_glibc": "2.39",
      "name": "rex-ox-1.2.3-linux-x86_64.tar.gz",
      "sha256": "{digests['tar']}"
    }},
    {{
      "kind": "rpm",
      "min_glibc": "2.39",
      "name": "rex-ox-1.2.3-1.x86_64.rpm",
      "sha256": "{digests['rpm']}"
    }}
  ],
  "commit": "{SHA}",
  "product": "rex-ox",
  "schema": 1,
  "version": "1.2.3"
}}
'''.encode("utf-8")
        data = self.path(X86).read_bytes()
        encoded = release_manifest.encode_manifest(version=VERSION, arch="x86_64", commit=SHA,
                                                   digests=digests, min_glibc="2.39")
        self.assertEqual(encoded, expected)
        self.assertEqual(data, expected)
        self.assertEqual(release_manifest.parse_manifest(data, version=VERSION, arch="x86_64"), json.loads(expected))
        self.assertEqual(self.assets(), before)
        self.assertEqual(self.run_script(env, "package-cache.py", "verify-handoff").returncode, 0)

    def test_identical_bytes_in_separate_output_directories(self):
        env = self.handoff(X86)
        result = self.generate(env)
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = self.path(X86).read_bytes()
        # The manifest describes assets, not the job that made or restored them.
        for name, metadata in (("second output", env),
                               ("new producer", env | {"PRODUCER_RUN": "321", "PRODUCER_ATTEMPT": "1"})):
            with self.subTest(name=name):
                other = self.root / name
                other.mkdir()
                result = self.generate(metadata, other)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.path(X86, other).read_bytes(), expected)

    def test_legacy_arm_handoff_adds_only_its_tar_manifest(self):
        x86 = self.handoff(X86)
        self.assertEqual(self.generate(x86).returncode, 0)
        x86_before = self.path(X86).read_bytes()
        arm = self.handoff(ARM, version=LEGACY_ARM_VERSION, glibc="2.38.1")
        before = self.assets()
        result = self.generate(arm)
        self.assertEqual(result.returncode, 0, result.stderr)
        arm_path = self.path(ARM, version=LEGACY_ARM_VERSION)
        self.assertEqual(set(self.output.iterdir()), {self.path(X86), arm_path})
        self.assertEqual(self.path(X86).read_bytes(), x86_before)
        digest = arm["CHECKSUM"][:64]
        expected = f'''{{
  "arch": "aarch64",
  "assets": [
    {{
      "kind": "tar",
      "min_glibc": "2.38.1",
      "name": "rex-ox-{LEGACY_ARM_VERSION}-linux-aarch64.tar.gz",
      "sha256": "{digest}"
    }}
  ],
  "commit": "{SHA}",
  "product": "rex-ox",
  "schema": 1,
  "version": "{LEGACY_ARM_VERSION}"
}}
'''.encode("utf-8")
        options = dict(version=LEGACY_ARM_VERSION, arch="aarch64", commit=SHA, min_glibc="2.38.1")
        encoded = release_manifest.encode_manifest(digests={"tar": digest}, **options)
        self.assertEqual(encoded, expected)
        self.assertEqual(arm_path.read_bytes(), expected)
        self.assertEqual(release_manifest.parse_manifest(expected, **options), json.loads(expected))
        self.assertEqual(release_manifest.parse_manifest(expected, digests={"tar": digest}, **options),
                         json.loads(expected))
        with self.assertRaises(ValueError):
            release_manifest.parse_manifest(expected, require_complete=True, **options)
        for digests in ({"tar": "f" * 64}, {"tar": digest, "rpm": "c" * 64}):
            with self.subTest(digests=digests), self.assertRaises(ValueError):
                release_manifest.parse_manifest(expected, digests=digests, **options)
        self.assertEqual(self.assets(), before)
        for env in (x86, arm):
            self.assertEqual(self.run_script(env, "package-cache.py", "verify-handoff").returncode, 0)

    def test_new_arm_handoff_cannot_produce_tar_only_manifest(self):
        self.assert_rejected(self.handoff(ARM, version="1.1.1"), "Supply a checksum for each expected package.")

    def assert_rejected(self, env, message):
        result = self.generate(env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(message, result.stderr)
        self.assertEqual(list(self.output.iterdir()), [])

    def test_uses_actual_package_cache_producer_outputs(self):
        env = self.handoff(X86)
        # A restored rehearsal can have a different producer run from the tag handoff.
        candidate = (f"rex-ox-package-v2-release-{SHA}-{X86}-{VERSION}-{env['CHECKSUM'][:64]}"
                     f"-rpm-{env['RPM_CHECKSUM'][:64]}-glibc-2.40-run-124-attempt-3")
        producer = self.run_script(env | {
            "CANDIDATE": candidate, "MATCHED_KEY": candidate, "GITHUB_OUTPUT": "job-outputs",
            "GITHUB_STEP_SUMMARY": "job-summary", "GITHUB_REPOSITORY": "example/project",
            "GITHUB_SERVER_URL": "https://example.invalid",
        }, "package-cache.py", "verify")
        self.assertEqual(producer.returncode, 0, producer.stderr)
        outputs = dict(line.split("=", 1) for line in (self.root / "job-outputs").read_text().splitlines())
        generated = self.generate(env | {key.upper().replace("-", "_"): value for key, value in outputs.items()})
        self.assertEqual(generated.returncode, 0, generated.stderr)
        records = json.loads(self.path(X86).read_bytes())["assets"]
        self.assertEqual([asset["min_glibc"] for asset in records], ["2.40", "2.40"])
        self.assertEqual([asset["sha256"] for asset in records], [outputs["checksum"][:64], outputs["rpm-checksum"][:64]])

    def test_missing_target_is_not_filled_from_another_architecture(self):
        x86 = self.handoff(X86)
        arm = x86 | {"PACKAGE_TARGET": ARM, "HANDOFF_KEY": x86["HANDOFF_KEY"].replace(X86, ARM),
                     "MATCHED_KEY": x86["MATCHED_KEY"].replace(X86, ARM)}
        self.assert_rejected(arm, "handoff could not be verified")

    def test_reject_invalid_tag_identity_and_job_metadata(self):
        env = self.handoff(X86)
        bad = {
            "VERSION": ("1.02.3", "1.2.4", "v1.2.3", "1.2.3-rc1"),
            "GITHUB_REF": ("refs/heads/main", "refs/tags/v1.2.4"),
            "PACKAGE_SHA": (SHA[:7], SHA.upper()),
            "PACKAGE_TARGET": ("linux-arm64", "x86_64", "../linux-x86_64"),
            "REQUIRES": ("", "glibc 2.039 or newer", "glibc 2.39 or newer\nextra", "GLIBC_2.39"),
            "PRODUCER_RUN": ("0", "-1", "1\nextra"),
            "PRODUCER_ATTEMPT": ("", "01", "two"),
        }
        for field, values in bad.items():
            for value in values:
                with self.subTest(field=field, value=value):
                    self.assert_rejected(env | {field: value}, "Use the ")
        for field in ("REQUIRES", "PRODUCER_RUN", "PRODUCER_ATTEMPT"):
            with self.subTest(missing=field):
                self.assert_rejected({key: value for key, value in env.items() if key != field}, f"Set {field}")

    def test_reject_output_too_large_for_the_parser(self):
        env = self.handoff(X86) | {"REQUIRES": "glibc 2." + "9" * 8192 + " or newer"}
        self.assert_rejected(env, "manifest is too large")

    def test_reject_unverified_handoff(self):
        env = self.handoff(X86)
        for invalid in ({"CACHE_HIT": "false"}, {"MATCHED_KEY": env["MATCHED_KEY"] + "-other"},
                        {"PACKAGE_SHA": "b" * 40}, {"GITHUB_EVENT_NAME": "workflow_dispatch"},
                        {"HANDOFF_KEY": env["HANDOFF_KEY"].replace("456-1", "456-3")},
                        {"CHECKSUM": env["CHECKSUM"] + "\n"}, {"RPM_CHECKSUM": ""}):
            with self.subTest(invalid=invalid):
                self.assert_rejected(env | invalid, "handoff could not be verified")

    def test_reject_missing_extra_or_replaced_assets(self):
        env = self.handoff(X86)
        directory = self.root / "target" / "release-assets" / X86
        for key, sidecar in (("CHECKSUM", "SHA256SUMS"), ("RPM_CHECKSUM", "rex-ox-1.2.3-1.x86_64.rpm.sha256")):
            with self.subTest(kind=key):
                name = env[key].split("  ")[1]
                asset = directory / name
                original = asset.read_bytes()
                asset.unlink()
                self.assert_rejected(env, "handoff could not be verified")
                self.write_asset(directory, name, sidecar, b"different bytes with a matching sidecar")
                self.assert_rejected(env, "handoff could not be verified")
                self.write_asset(directory, name, sidecar, original)
        (directory / "unqualified.deb").touch()
        self.assert_rejected(env, "handoff could not be verified")

    def test_reject_writing_into_handoff_even_through_alias(self):
        env = self.handoff(X86)
        before = self.assets()
        handoffs = self.root / "target" / "release-assets"
        alias = self.root / "alias"
        alias.symlink_to(handoffs / X86, target_is_directory=True)
        for output in (handoffs, handoffs / X86, alias):
            with self.subTest(output=output):
                result = self.generate(env, output)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("outside target/release-assets", result.stderr)
        self.assertEqual(self.assets(), before)
        self.assertEqual(set(handoffs.iterdir()), {handoffs / X86})

    def test_reject_overwriting_existing_manifest(self):
        env = self.handoff(X86)
        self.path(X86).write_bytes(b"existing manifest\n")
        result = self.generate(env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("already exists", result.stderr)
        self.assertEqual(self.path(X86).read_bytes(), b"existing manifest\n")

    def test_failed_write_allows_retry(self):
        env = self.handoff(X86)
        result = self.run_script(env, "release_manifest.py", self.output,
                                 preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_FSIZE, (100, 100)))
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(list(self.output.iterdir()), [])
        retry = self.generate(env)
        self.assertEqual(retry.returncode, 0, retry.stderr)


class ParseManifestTests(unittest.TestCase):
    def setUp(self):
        self.parse = release_manifest.parse_manifest
        self.doc = {
            "schema": 1, "product": "rex-ox", "version": VERSION, "commit": SHA, "arch": "x86_64",
            "assets": [
                {"kind": "tar", "name": "rex-ox-1.2.3-linux-x86_64.tar.gz", "sha256": "b" * 64, "min_glibc": "2.39"},
                {"kind": "rpm", "name": "rex-ox-1.2.3-1.x86_64.rpm", "sha256": "c" * 64, "min_glibc": "2.39"},
            ],
        }
        self.expected = {"version": VERSION, "arch": "x86_64", "commit": SHA,
                         "digests": {"tar": "b" * 64, "rpm": "c" * 64}, "min_glibc": "2.39"}

    def validate(self, doc, **overrides):
        return self.parse(json.dumps(doc).encode("utf-8"), **(self.expected | overrides))

    def test_accept_document_with_expected_identity_and_values(self):
        self.assertEqual(self.validate(self.doc), self.doc)

    def test_complete_aarch64_manifest_requires_native_tar_and_rpm(self):
        tar, rpm = self.doc["assets"]
        arm_tar = tar | {"name": "rex-ox-1.2.3-linux-aarch64.tar.gz", "sha256": "d" * 64}
        arm_rpm = rpm | {"name": "rex-ox-1.2.3-1.aarch64.rpm", "sha256": "e" * 64}
        doc = self.doc | {"arch": "aarch64", "assets": [arm_tar, arm_rpm]}
        options = {"arch": "aarch64", "digests": {"tar": "d" * 64, "rpm": "e" * 64}}
        complete = release_manifest.encode_manifest(**(self.expected | options))
        self.assertEqual(json.loads(complete), doc)
        self.assertEqual(self.validate(doc, **options, require_complete=True), doc)
        self.assertEqual(self.parse(complete, **(self.expected | options)), doc)
        candidate_parse = runpy.run_path(SCRIPTS / "release/check-proofs.py")["parse"]
        self.assertEqual(candidate_parse(complete, VERSION, SHA, "aarch64"), doc)
        legacy = json.dumps(doc | {"assets": [arm_tar]}).encode("utf-8")
        with self.assertRaises(ValueError):
            candidate_parse(legacy, VERSION, SHA, "aarch64")
        for assets in ([tar, arm_rpm], [arm_tar, rpm], [arm_rpm, arm_tar], [arm_rpm], [arm_tar],
                       [arm_tar, arm_rpm | {"min_glibc": "2.38"}]):
            with self.subTest(assets=assets), self.assertRaises(ValueError):
                self.validate(doc | {"assets": assets}, arch="aarch64", digests=None, require_complete=True)
        for digests in (self.expected["digests"], {"tar": "d" * 64}, options["digests"] | {"deb": "f" * 64}):
            with self.subTest(digests=digests), self.assertRaises(ValueError):
                self.validate(doc, arch="aarch64", digests=digests)

    def test_tar_only_aarch64_manifest_cutoff_is_inclusive_and_numeric(self):
        digest = "b" * 64
        for version, allowed in (("0.99.99", True), ("1.0.10", True), (LEGACY_ARM_VERSION, True),
                                 ("1.1.1", False), ("1.10.0", False), ("2.0.0", False)):
            with self.subTest(version=version):
                options = self.expected | {"version": version, "arch": "aarch64", "digests": {"tar": digest}}
                tar = self.doc["assets"][0] | {"name": f"rex-ox-{version}-linux-aarch64.tar.gz"}
                doc = self.doc | {"version": version, "arch": "aarch64", "assets": [tar]}
                if allowed:
                    self.assertEqual(self.validate(doc, **options), doc)
                    self.assertEqual(json.loads(release_manifest.encode_manifest(**options)), doc)
                else:
                    with self.assertRaisesRegex(ValueError, "does not list the expected packages"):
                        self.validate(doc, **(options | {"digests": None}))
                    with self.assertRaisesRegex(ValueError, "Supply a checksum for each expected package"):
                        release_manifest.encode_manifest(**options)

    def test_x86_encoder_requires_complete_target_digests(self):
        for digests in ({"tar": "b" * 64}, self.expected["digests"] | {"deb": "d" * 64},
                        self.expected["digests"] | {"tar": "INVALID"}):
            with self.subTest(digests=digests), self.assertRaises(ValueError):
                release_manifest.encode_manifest(**(self.expected | {"digests": digests}))

    def test_reject_missing_or_extra_fields(self):
        for field in self.doc:
            with self.subTest(missing=field), self.assertRaises(ValueError):
                self.validate({key: value for key, value in self.doc.items() if field != key})
        with self.assertRaises(ValueError):
            self.validate(self.doc | {"extra": 1})
        for field in self.doc["assets"][0]:
            doc = deepcopy(self.doc)
            del doc["assets"][0][field]
            with self.subTest(missing=field), self.assertRaises(ValueError):
                self.validate(doc)
        doc = deepcopy(self.doc)
        doc["assets"][0]["extra"] = 1
        with self.assertRaises(ValueError):
            self.validate(doc)

    def test_reject_wrong_schema_identity_and_types(self):
        for doc in (None, [], "json", 1):
            with self.subTest(doc=doc), self.assertRaises(ValueError):
                self.validate(doc)
        for field, values in {
            "schema": (2, True, 1.0, "1"), "product": ("other", None), "version": ("1.2.4", "1.02.3", 123),
            "commit": ("f" * 40, SHA[:7], []), "arch": ("aarch64", "amd64", 64), "assets": ({}, "tar", None),
        }.items():
            for value in values:
                with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                    self.validate(self.doc | {field: value})

    def test_reject_missing_extra_duplicate_and_wrong_record_kinds(self):
        tar, rpm = self.doc["assets"]
        for assets in ([], [tar], [rpm], [tar, rpm, rpm], [tar, tar], [rpm, rpm], [rpm, tar], [tar, 1],
                       [tar, rpm | {"kind": "deb"}], [tar, rpm | {"kind": []}]):
            with self.subTest(assets=assets), self.assertRaises(ValueError):
                self.validate(self.doc | {"assets": assets})
        arm = self.doc | {"arch": "aarch64"}
        arm_tar = tar | {"name": "rex-ox-1.2.3-linux-aarch64.tar.gz"}
        for assets in ([arm_tar, rpm], [rpm], [tar]):
            with self.subTest(assets=assets), self.assertRaises(ValueError):
                self.validate(arm | {"assets": assets}, arch="aarch64", digests=None)

    def test_reject_wrong_name_digest_and_floor(self):
        tar, rpm = self.doc["assets"]
        for field, values in {
            "name": (None, "../" + tar["name"], "/" + tar["name"], "dir/" + tar["name"],
                     tar["name"].replace("x86_64", "aarch64"), tar["name"].replace(VERSION, "1.2.4"), rpm["name"]),
            "sha256": (0, "b" * 63, "B" * 64, "g" * 64, "e" * 64),
            "min_glibc": (2.39, "2.039", "GLIBC_2.39", "2.39\n", "2.38"),
        }.items():
            for value in values:
                with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                    self.validate(self.doc | {"assets": [tar | {field: value}, rpm]})
        # Both consistent-but-wrong floors and internally inconsistent floors are rejected.
        with self.assertRaises(ValueError):
            self.validate(self.doc | {"assets": [asset | {"min_glibc": "2.38"} for asset in (tar, rpm)]})
        with self.assertRaises(ValueError):
            self.validate(self.doc | {"assets": [tar, rpm | {"min_glibc": "2.38"}]}, min_glibc=None)

    def test_reject_duplicate_json_keys_even_with_same_value(self):
        original = json.dumps(self.doc).encode("utf-8")
        for field in (b'"schema": 1,', b'"kind": "tar",'):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "repeats a JSON key"):
                self.parse(original.replace(field, field + field, 1), **self.expected)

    def test_reject_invalid_utf8_json_and_oversized_input(self):
        for raw in (b"\xff", b"{", b"[" * 2000, b" " * 16_384 + json.dumps(self.doc).encode("utf-8")):
            with self.subTest(length=len(raw)), self.assertRaises(ValueError):
                self.parse(raw, **self.expected)


class DebManifestTests(unittest.TestCase):
    def setUp(self):
        self.expected = {"version": VERSION, "commit": SHA, "tar_sha256": "b" * 64,
                         "sha256": "d" * 64, "min_glibc": "2.39"}
        self.data = f'''{{
  "arch": "amd64",
  "asset": {{
    "kind": "deb",
    "min_glibc": "2.39",
    "name": "rex-ox_1.2.3-1_amd64.deb",
    "sha256": "{self.expected['sha256']}"
  }},
  "commit": "{SHA}",
  "product": "rex-ox",
  "purpose": "debian-package",
  "schema": 1,
  "tar_sha256": "{self.expected['tar_sha256']}",
  "version": "1.2.3"
}}
'''.encode("utf-8")
        self.doc = json.loads(self.data)
        self.parse = release_manifest.parse_deb_manifest

    def validate(self, document, **expected):
        data = (json.dumps(document, sort_keys=True, indent=2) + "\n").encode("utf-8")
        return self.parse(data, version=VERSION, **expected)

    def test_canonical_bytes_and_name(self):
        self.assertEqual(release_manifest.deb_manifest_name(VERSION), "rex-ox-1.2.3-linux-amd64.deb-manifest-v1.json")
        self.assertEqual(release_manifest.encode_deb_manifest(**self.expected), self.data)
        self.assertEqual(self.parse(self.data, **self.expected), self.doc)
        self.assertEqual(self.parse(self.data, version=VERSION), self.doc)

    def test_arm64_canonical_bytes_and_name(self):
        expected = self.expected | {"arch": "arm64", "tar_sha256": "e" * 64, "sha256": "f" * 64}
        data = (self.data.replace(b"amd64", b"arm64").replace(b"b" * 64, b"e" * 64)
                .replace(b"d" * 64, b"f" * 64))
        self.assertEqual(release_manifest.deb_manifest_name(VERSION, arch="arm64"),
                         "rex-ox-1.2.3-linux-arm64.deb-manifest-v1.json")
        self.assertEqual(release_manifest.encode_deb_manifest(**expected), data)
        self.assertEqual(self.parse(data, **expected), json.loads(data))
        for foreign_data, options in ((data, {"version": VERSION}),
                                      (self.data, {"version": VERSION, "arch": "arm64"}),
                                      (data.replace(b"_arm64.deb", b"_amd64.deb"), expected),
                                      (data, expected | {"tar_sha256": self.expected["tar_sha256"]}),
                                      (data, expected | {"sha256": self.expected["sha256"]}),
                                      (data, expected | {"arch": "aarch64"})):
            with self.subTest(options=options, data=foreign_data), self.assertRaises(ValueError):
                self.parse(foreign_data, **options)

    def test_reject_noncanonical_json(self):
        for data in (self.data.rstrip(b"\n"), self.data + b"\n", json.dumps(self.doc).encode("utf-8")):
            with self.subTest(data=data), self.assertRaisesRegex(ValueError, "expected JSON format"):
                self.parse(data, version=VERSION)

    def test_reject_manifest_substitution_in_both_directions(self):
        for arch, deb_arch in (("x86_64", "amd64"), ("aarch64", "arm64")):
            with self.subTest(arch=arch):
                data = release_manifest.encode_manifest(version=VERSION, arch=arch, commit=SHA,
                                                        digests={"tar": "b" * 64, "rpm": "c" * 64}, min_glibc="2.39")
                deb = release_manifest.encode_deb_manifest(**self.expected, arch=deb_arch)
                with self.assertRaises(ValueError):
                    self.parse(data, version=VERSION, arch=deb_arch)
                with self.assertRaises(ValueError):
                    release_manifest.parse_manifest(deb, version=VERSION, arch=arch)

    def test_reject_missing_extra_and_duplicate_fields_at_both_levels(self):
        asset = self.doc["asset"]
        for key in self.doc:
            with self.subTest(field=key), self.assertRaises(ValueError):
                self.validate({k: v for k, v in self.doc.items() if k != key})
        for key in asset:
            with self.subTest(asset_field=key), self.assertRaises(ValueError):
                self.validate(self.doc | {"asset": {k: v for k, v in asset.items() if k != key}})
        for doc in (self.doc | {"assets": []}, self.doc | {"asset": asset | {"extra": "other"}}):
            with self.assertRaises(ValueError):
                self.validate(doc)
        for field in (b'"schema": 1,', b'"kind": "deb",'):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "repeats a JSON key"):
                self.parse(self.data.replace(field, field + field, 1), version=VERSION)

    def test_reject_wrong_identity_types_or_values(self):
        for key, invalid in {
            "schema": (True, 1.0, "1", 2), "purpose": (None, "tar", "debian-package-qualification"),
            "product": (None, "other"), "version": (123, "1.2.4", "1.02.3"),
            "arch": ("x86_64", "aarch64", "arm64"), "commit": ([], SHA.upper(), SHA[:7]),
            "tar_sha256": (0, "B" * 64, "b" * 63), "asset": (None, [], [self.doc["asset"]]),
        }.items():
            for value in invalid:
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    self.validate(self.doc | {key: value})
        for key, invalid in {
            "kind": (None, "tar", "rpm"), "name": (None, "dir/rex-ox_1.2.3-1_amd64.deb", "rex-ox_1.2.3-1_arm64.deb",
                                                  "rex-ox_1.2.4-1_amd64.deb", "../rex-ox_1.2.3-1_amd64.deb"),
            "sha256": ([], "D" * 64, "g" * 64), "min_glibc": (2.39, "2.039", "GLIBC_2.39", "2.39\n"),
        }.items():
            for value in invalid:
                with self.subTest(asset_key=key, value=value), self.assertRaises(ValueError):
                    self.validate(self.doc | {"asset": self.doc["asset"] | {key: value}})

    def test_reject_valid_but_unexpected_values(self):
        for key, value in {"version": "1.2.4", "commit": "f" * 40, "tar_sha256": "e" * 64,
                           "sha256": "e" * 64, "min_glibc": "2.38.1"}.items():
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.parse(self.data, **(self.expected | {key: value}))

    def test_reject_invalid_json_utf8_and_oversized_input(self):
        for data in (b"null", b"[]", b"\xff", b"{", b"[" * 2000, self.data + b"{}",
                     b" " * (16_385 - len(self.data)) + self.data):
            with self.subTest(length=len(data)), self.assertRaises(ValueError):
                self.parse(data, version=VERSION)

    def test_encoder_rejects_invalid_or_oversized_values(self):
        for overrides in ({"version": "v1.2.3"}, {"commit": SHA[:7]}, {"tar_sha256": "B" * 64},
                          {"sha256": "d" * 63}, {"arch": "aarch64"}, {"min_glibc": "2.039"},
                          {"min_glibc": "2." + "9" * 16_384}):
            with self.subTest(field=next(iter(overrides))), self.assertRaises(ValueError):
                release_manifest.encode_deb_manifest(**(self.expected | overrides))


class OfflinePackageVerificationTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.asset = self.root / "rex-ox_1.2.3-1_amd64.deb"
        self.package = b"Debian control and data fixture"
        self.asset.write_bytes(self.package)
        self.signed = release_manifest.encode_deb_manifest(version=VERSION, commit=SHA, tar_sha256="b" * 64,
                                                           sha256=hashlib.sha256(self.package).hexdigest(),
                                                           min_glibc="2.39")
        self.manifest = self.root / release_manifest.deb_manifest_name(VERSION)
        self.manifest.write_bytes(self.signed)
        self.bundle = self.root / "proof.json"
        self.bundle.write_text(json.dumps({
            "mediaType": release_verify.BUNDLE_TYPE, "messageSignature": {}, "verificationMaterial": {
                "certificate": {}, "tlogEntries": [{
                    "logIndex": "0", "kindVersion": {"kind": "hashedrekord", "version": "0.0.1"},
                    "inclusionProof": {"logIndex": "0", "checkpoint": {"envelope": "fixture"}},
                    "inclusionPromise": {"signedEntryTimestamp": "fixture"},
                }],
            },
        }))
        self.trusted_root = self.root / "trusted-root.json"
        self.trusted_root.write_bytes(b"{}\n")
        self.policy = self.root / "policy.json"
        self.policy.write_text(json.dumps({
            "schema": 1, "profile": "test", "expires": "9999-12-31", "repository": "release-fixture/rex-ox",
            "workflows": [".github/workflows/release-linux.yml"],
            "tags": {f"v{version}": SHA for version in (VERSION, LEGACY_ARM_VERSION)},
            "trusted_root_sha256": hashlib.sha256(self.trusted_root.read_bytes()).hexdigest(),
        }))
        self.trust_flags = ["--sigstore-policy", str(self.policy), "--trusted-root", str(self.trusted_root)]

    def cli_args(self, arch="x86_64", kind="deb", asset=None, *, version=VERSION):
        return [str(SCRIPTS / "release_verify.py"), version, arch, kind, str(self.manifest), str(self.bundle),
                str(asset or self.asset)]

    def run_offline(self, signed, *, arch="x86_64", kind="deb", asset=None, replace_manifest=False, version=VERSION):
        # Stub only the reviewed executable. The verifier still snapshots the inputs and selects the parser.
        cosign = self.root / "cosign"

        def verify_blob(command, **kwargs):
            self.assertEqual(command[:3], [cosign, "verify-blob", "--new-bundle-format=true"])
            self.assertEqual(command[7:-2], [
                "--certificate-oidc-issuer", "https://token.actions.githubusercontent.com",
                "--certificate-identity", f"https://github.com/release-fixture/rex-ox/.github/workflows/release-linux.yml@refs/tags/v{version}",
                "--certificate-github-workflow-repository", "release-fixture/rex-ox",
                "--certificate-github-workflow-ref", f"refs/tags/v{version}",
                "--certificate-github-workflow-sha", SHA,
            ])
            self.assertEqual(command[4].read_bytes(), self.trusted_root.read_bytes())
            self.assertEqual(command[6].read_bytes(), self.bundle.read_bytes())
            self.assertNotEqual(command[-1], self.manifest)
            if replace_manifest:
                self.manifest.write_bytes(b"replaced after snapshot")
            return subprocess.CompletedProcess(command, int(command[-1].read_bytes() != signed))

        with (patch.object(sys, "argv", self.cli_args(arch, kind, asset, version=version) + self.trust_flags),
              patch.object(release_verify, "SNAPSHOT_BASE", self.root),
              patch.object(release_verify, "pinned_cosign", return_value=nullcontext(cosign)),
              patch.object(release_verify.subprocess, "run", side_effect=verify_blob),
              redirect_stdout(StringIO()) as output):
            release_verify.main()
        return output.getvalue()

    def test_verify_exact_snapshot_and_open_package(self):
        self.assertEqual(self.run_offline(self.signed, replace_manifest=True), f"Verified {self.asset.name}\n")
        self.assertEqual(self.manifest.read_bytes(), b"replaced after snapshot")

    def test_reject_changed_manifest_bytes_and_v1_substitutions(self):
        self.manifest.write_bytes(self.signed + b"\n")
        with self.assertRaisesRegex(SystemExit, "proof could not be verified"):
            self.run_offline(self.signed)
        tar = release_manifest.encode_manifest(version=VERSION, arch="x86_64", commit=SHA,
                                               digests={"tar": "b" * 64, "rpm": "c" * 64}, min_glibc="2.39")
        with self.assertRaisesRegex(SystemExit, "proof could not be verified"):
            self.run_offline(tar)
        for signed in (tar, self.signed.replace(SHA.encode("ascii"), b"f" * 40)):
            self.manifest.write_bytes(signed)
            with self.assertRaisesRegex(SystemExit, "signed release details do not match"):
                self.run_offline(signed)

    def test_reject_wrong_package_name_and_digest(self):
        renamed = self.asset.with_name("other.deb")
        renamed.write_bytes(self.package)
        with self.assertRaisesRegex(SystemExit, "asset name does not match"):
            self.run_offline(self.signed, asset=renamed)
        self.asset.write_bytes(self.package.replace(b"control", b"changed"))
        with self.assertRaisesRegex(SystemExit, "asset digest does not match"):
            self.run_offline(self.signed)

    def test_verify_arm64_deb_and_aarch64_rpm_without_accepting_x86_64(self):
        digest = hashlib.sha256(self.package).hexdigest()
        deb = release_manifest.encode_deb_manifest(version=VERSION, arch="arm64", commit=SHA, tar_sha256="e" * 64,
                                                    sha256=digest, min_glibc="2.39")
        native = release_manifest.encode_manifest(version=VERSION, arch="aarch64", commit=SHA,
                                                   digests={"tar": "e" * 64, "rpm": digest}, min_glibc="2.39")
        for kind, name, signed in (("deb", "rex-ox_1.2.3-1_arm64.deb", deb),
                                   ("rpm", "rex-ox-1.2.3-1.aarch64.rpm", native)):
            with self.subTest(kind=kind):
                asset = self.root / name
                asset.write_bytes(self.package)
                self.manifest.write_bytes(signed)
                self.assertEqual(self.run_offline(signed, arch="aarch64", kind=kind, asset=asset), f"Verified {name}\n")
                with self.assertRaisesRegex(SystemExit, "signed release details do not match"):
                    self.run_offline(signed, arch="x86_64", kind=kind, asset=asset)
        self.manifest.write_bytes(self.signed)
        with self.assertRaisesRegex(SystemExit, "signed release details do not match"):
            self.run_offline(self.signed, arch="aarch64")

    def test_offline_aarch64_tar_only_requires_legacy_release(self):
        digest = hashlib.sha256(self.package).hexdigest()
        legacy = release_manifest.encode_manifest(version=LEGACY_ARM_VERSION, arch="aarch64", commit=SHA,
                                                   digests={"tar": digest}, min_glibc="2.39")
        self.manifest.write_bytes(legacy)
        archive = self.root / f"rex-ox-{LEGACY_ARM_VERSION}-linux-aarch64.tar.gz"
        archive.write_bytes(self.package)
        options = {"version": LEGACY_ARM_VERSION, "arch": "aarch64"}
        self.assertEqual(self.run_offline(legacy, kind="tar", asset=archive, **options), f"Verified {archive.name}\n")
        with self.assertRaisesRegex(SystemExit, "signed manifest has no rpm package"):
            self.run_offline(legacy, kind="rpm", **options)
        newer = legacy.replace(LEGACY_ARM_VERSION.encode("ascii"), VERSION.encode("ascii"))
        self.manifest.write_bytes(newer)
        archive = archive.rename(archive.with_name(archive.name.replace(LEGACY_ARM_VERSION, VERSION)))
        with self.assertRaisesRegex(SystemExit, "signed release details do not match"):
            self.run_offline(newer, arch="aarch64", kind="tar", asset=archive)

    def test_deb_requires_sigstore_and_a_linux_architecture_before_verification(self):
        openssh = ["--allowed-signers", str(self.policy)]
        for arch, flags, message in (("x86_64", openssh, "supply --sigstore-policy and --trusted-root"),
                                     ("aarch64", openssh, "supply --sigstore-policy and --trusted-root"),
                                     ("arm64", self.trust_flags, "invalid choice")):
            with self.subTest(arch=arch):
                result = subprocess.run([sys.executable, "-I", "-B", *self.cli_args(arch), *flags],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(message, result.stderr)


if __name__ == "__main__":
    unittest.main()
