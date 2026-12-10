#!/usr/bin/env python3
"""Exercise the release manifest codecs."""

from copy import deepcopy
import json
from pathlib import Path
import runpy
import sys
import unittest


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_manifest


VERSION = "1.2.3"
LEGACY_ARM_VERSION = "1.1.0"
SHA = "a" * 40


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


if __name__ == "__main__":
    unittest.main()
