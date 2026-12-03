#!/usr/bin/env python3
"""Exercise the release manifest producer with offline handoff fixtures."""

from copy import deepcopy
import hashlib
import importlib.util
import json
from pathlib import Path
import resource
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
VERSION = "1.2.3"
SHA = "a" * 40
X86 = "linux-x86_64"
ARM = "linux-aarch64"
SPEC = importlib.util.spec_from_file_location("release_manifest", SCRIPTS / "release_manifest.py")


class ReleaseManifestTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.output = self.root / "manifests"
        self.output.mkdir()

    def handoff(self, target, *, glibc="2.39"):
        directory = self.root / "target" / "release-assets" / target
        directory.mkdir(parents=True)
        key = f"rex-ox-release-456-1-package-{SHA}-{target}"
        env = {
            "VERSION": VERSION, "PACKAGE_TARGET": target, "PACKAGE_SHA": SHA,
            "GITHUB_EVENT_NAME": "push", "GITHUB_REF": f"refs/tags/v{VERSION}",
            "GITHUB_RUN_ID": "456", "GITHUB_RUN_ATTEMPT": "2", "HANDOFF_KEY": key,
            "MATCHED_KEY": key, "CACHE_HIT": "true", "REQUIRES": f"glibc {glibc} or newer",
            "PRODUCER_RUN": "123", "PRODUCER_ATTEMPT": "3",
        }
        archive = f"rex-ox-{VERSION}-{target}.tar.gz"
        sidecar = "SHA256SUMS" if target == X86 else "SHA256SUMS-aarch64"
        env["CHECKSUM"] = self.write_asset(directory, archive, sidecar, f"{target} tar fixture".encode("ascii"))
        if target == X86:
            rpm = f"rex-ox-{VERSION}-1.x86_64.rpm"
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

    def path(self, target, output=None):
        return (output or self.output) / f"rex-ox-{VERSION}-{target}.manifest-v1.json"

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
        self.assertEqual(data, expected)
        self.assertEqual(manifest_module().parse_manifest(data, version=VERSION, arch="x86_64"), json.loads(expected))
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

    def test_optional_arm_adds_only_its_own_manifest(self):
        x86 = self.handoff(X86)
        self.assertEqual(self.generate(x86).returncode, 0)
        x86_before = self.path(X86).read_bytes()
        arm = self.handoff(ARM, glibc="2.38.1")
        before = self.assets()
        self.assertEqual(self.generate(arm).returncode, 0)
        self.assertEqual(set(self.output.iterdir()), {self.path(X86), self.path(ARM)})
        self.assertEqual(self.path(X86).read_bytes(), x86_before)
        doc = manifest_module().parse_manifest(self.path(ARM).read_bytes(), version=VERSION, arch="aarch64",
                                               commit=SHA, digests={"tar": arm["CHECKSUM"][:64]}, min_glibc="2.38.1")
        self.assertEqual(doc["assets"], [{"kind": "tar", "min_glibc": "2.38.1",
                                          "name": "rex-ox-1.2.3-linux-aarch64.tar.gz", "sha256": arm["CHECKSUM"][:64]}])
        self.assertEqual(self.assets(), before)
        for env in (x86, arm):
            self.assertEqual(self.run_script(env, "package-cache.py", "verify-handoff").returncode, 0)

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


def manifest_module():
    module = importlib.util.module_from_spec(SPEC)
    SPEC.loader.exec_module(module)
    return module


class ParseManifestTests(unittest.TestCase):
    def setUp(self):
        self.parse = manifest_module().parse_manifest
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


if __name__ == "__main__":
    unittest.main()
