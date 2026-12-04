#!/usr/bin/env python3
"""Exercise the release cache contract without Actions or credentials."""

import hashlib
import importlib.util
from io import BytesIO
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit


spec = importlib.util.spec_from_file_location("package_cache", Path(__file__).with_name("package-cache.py"))
cache = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cache)
VERSION = "1.2.3"
SHA = "a" * 40
X86 = "linux-x86_64"
ARM = "linux-aarch64"
PREFIX = f"rex-ox-package-v2-release-{SHA}-{X86}-{VERSION}-"
ARM_PREFIX = f"rex-ox-package-v2-release-{SHA}-{ARM}-{VERSION}-"
ASSET = f"rex-ox-{VERSION}-{X86}.tar.gz"
ARM_ASSET = f"rex-ox-{VERSION}-{ARM}.tar.gz"
RPM = f"rex-ox-{VERSION}-1.x86_64.rpm"
BRANCH = "refs/heads/preview/example"
PR = "refs/pull/1/merge"
TAG = "refs/tags/v1.2.3"


class PackageCacheTests(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(tempfile.TemporaryDirectory())
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp)
        self.directory = Path("target/release-assets") / X86
        self.directory.mkdir(parents=True)
        self.arm_directory = self.directory.with_name(ARM)
        self.arm_directory.mkdir()
        self.archive = self.directory / ASSET
        self.manifest = self.directory / "SHA256SUMS"
        self.rpm = self.directory / RPM
        self.rpm_manifest = self.directory / f"{RPM}.sha256"
        self.digest, self.checksum = self.write_asset(self.archive, self.manifest, b"rehearsal")
        self.rpm_digest, self.rpm_checksum = self.write_asset(self.rpm, self.rpm_manifest, b"packaged rehearsal")
        self.key = PREFIX + f"{self.digest}-rpm-{self.rpm_digest}-glibc-2.39-run-123-attempt-2"
        self.arm_archive = self.arm_directory / ARM_ASSET
        self.arm_manifest = self.arm_directory / "SHA256SUMS-aarch64"
        self.arm_digest, self.arm_checksum = self.write_asset(self.arm_archive, self.arm_manifest, b"arm rehearsal")
        self.arm_key = ARM_PREFIX + f"{self.arm_digest}-glibc-2.39-run-124-attempt-3"
        self.enterContext(patch.dict(os.environ, {
            "VERSION": VERSION, "PACKAGE_SHA": SHA, "PACKAGE_TARGET": X86,
            "GITHUB_RUN_ID": "456", "GITHUB_RUN_ATTEMPT": "1",
            "GITHUB_EVENT_NAME": "push", "GITHUB_REF": TAG, "GITHUB_REPOSITORY": "example/project",
            "GITHUB_SERVER_URL": "https://example.invalid", "GITHUB_API_URL": "https://example.invalid/api",
            "GH_TOKEN": "unused", "GITHUB_STEP_SUMMARY": "summary", "GITHUB_OUTPUT": "output",
            "BUILD_GLIBC": "2.39", "CACHE_HIT": "", "CANDIDATE": "", "MATCHED_KEY": "",
        }, clear=True))

    @staticmethod
    def write_asset(asset, manifest, content):
        asset.write_bytes(content)
        digest = hashlib.sha256(content).hexdigest()
        checksum = f"{digest}  {asset.name}"
        manifest.write_text(checksum + "\n")
        return digest, checksum

    def invoke(self, command, **env):
        Path("output").write_text("")
        with patch.dict(os.environ, env):
            cache.main(command)
        return dict(line.split("=", 1) for line in Path("output").read_text().splitlines())

    def test_lookup_scope_and_api(self):
        for target, prefix, release_key in ((X86, PREFIX, self.key), (ARM, ARM_PREFIX, self.arm_key)):
            for event, ref, source in (("push", TAG, cache.MAIN), ("workflow_dispatch", BRANCH, BRANCH),
                                       ("workflow_dispatch", cache.MAIN, None), ("pull_request", PR, PR),
                                       ("pull_request", BRANCH, None)):
                preview = ref in (BRANCH, PR)
                key = release_key.replace("-release-", "-preview-") if preview else release_key
                response = json.dumps({"actions_caches": [{"key": key, "ref": source}]}).encode()
                with self.subTest(target=target, ref=ref), patch.object(cache, "urlopen", return_value=BytesIO(response)) as api:
                    outputs = self.invoke("lookup", PACKAGE_TARGET=target, GITHUB_EVENT_NAME=event, GITHUB_REF=ref)
                    if source:
                        query = parse_qs(urlsplit(api.call_args.args[0].full_url).query)
                        self.assertEqual(query["ref"], [source])
                        self.assertEqual(query["key"], [prefix.replace("-release-", "-preview-") if preview else prefix])
                        self.assertEqual(outputs, {"key": key})
                    else:
                        api.assert_not_called()
                        self.assertEqual(outputs, {})

    def test_hosted_preview_cache_is_separate_from_legacy_packages(self):
        key = self.key.replace("-release-", "-hosted-preview-")
        for event, ref, lookup in (("pull_request", PR, True), ("workflow_dispatch", BRANCH, True),
                                   ("workflow_dispatch", cache.MAIN, False), ("push", TAG, False)):
            env = dict(PACKAGE_CACHE_MODE="hosted-preview", GITHUB_EVENT_NAME=event, GITHUB_REF=ref)
            response = json.dumps({"actions_caches": [{"key": key, "ref": ref}]}).encode()
            with self.subTest(ref=ref), patch.object(cache, "urlopen", return_value=BytesIO(response)) as api:
                self.assertEqual(self.invoke("lookup", **env), {"key": key} if lookup else {})
                saved = self.invoke("verify", **env)["save-key"]
                if lookup:
                    query = parse_qs(urlsplit(api.call_args.args[0].full_url).query)
                    self.assertEqual(query["ref"], [ref])
                    self.assertEqual(query["key"], [PREFIX.replace("-release-", "-hosted-preview-")])
                    self.assertEqual(saved, key.replace("run-123-attempt-2", "run-456-attempt-1"))
                    with self.assertRaisesRegex(ValueError, "invalid rehearsal cache key"):
                        self.invoke("verify", CACHE_HIT="true", CANDIDATE=self.key, MATCHED_KEY=self.key, **env)
                else:
                    api.assert_not_called()
                    self.assertEqual(saved, "")

    def test_unavailable_and_wrong_candidates(self):
        with patch.object(cache, "urlopen", return_value=BytesIO(b'{"actions_caches":[]}')):
            self.assertEqual(self.invoke("lookup"), {})
        with patch.object(cache, "urlopen", side_effect=TimeoutError):
            self.assertEqual(self.invoke("lookup"), {})
        legacy = self.key.replace("-v2-", "-v1-").replace(f"-rpm-{self.rpm_digest}", "")
        for ref, key in ((BRANCH, self.key), (cache.MAIN, self.key.replace(SHA, SHA[:7])),
                         (cache.MAIN, self.key.replace(VERSION, "1.2.4")), (cache.MAIN, self.key + "\ninjected=1"),
                         (cache.MAIN, legacy), (cache.MAIN, self.key.replace(self.rpm_digest, "bad")),
                         (cache.MAIN, self.arm_key), (cache.MAIN, self.arm_key.replace(ARM, X86))):
            response = json.dumps({"actions_caches": [{"ref": ref, "key": key}]}).encode()
            with self.subTest(key=key), patch.object(cache, "urlopen", return_value=BytesIO(response)), self.assertRaises(ValueError):
                self.invoke("lookup")

    def test_unreadable_response_is_not_a_package(self):
        with patch.object(cache, "urlopen") as api:
            api.return_value.__enter__.return_value.read.side_effect = cache.IncompleteRead(b"{", 25)
            self.assertEqual(self.invoke("lookup"), {})
        for headers, limited in (({"Retry-After": "60"}, True), ({"X-RateLimit-Remaining": "0"}, True), ({}, False)):
            error = cache.HTTPError("https://example.invalid", 403, "Forbidden", headers, None)
            self.addCleanup(error.close)
            with self.subTest(headers=headers), patch.object(cache, "urlopen", side_effect=error):
                if limited:
                    self.assertEqual(self.invoke("lookup"), {})
                else:
                    with self.assertRaises(cache.HTTPError):
                        self.invoke("lookup")

    def test_build_save_policy_and_eviction_fallback(self):
        for target, key in ((X86, self.key), (ARM, self.arm_key)):
            for event, ref, namespace in (("workflow_dispatch", cache.MAIN, "release"), ("workflow_dispatch", BRANCH, "preview"),
                                          ("push", TAG, None), ("pull_request", PR, "preview"),
                                          ("pull_request", BRANCH, None)):
                with self.subTest(target=target, ref=ref):
                    output = self.invoke("verify", PACKAGE_TARGET=target, GITHUB_EVENT_NAME=event, GITHUB_REF=ref, CANDIDATE=key)
                    self.assertEqual(output["producer-run"], "456")
                    save_key = ""
                    if namespace:
                        save_key = key.split("-run-")[0].replace("-release-", f"-{namespace}-") + "-run-456-attempt-1"
                    self.assertEqual(output["save-key"], save_key)
        with self.assertRaises(ValueError):
            self.invoke("verify", BUILD_GLIBC="")

    def test_exact_restore_with_local_staging(self):
        local = Path("target/package")
        nested = local / "rpmbuild/RPMS/x86_64"
        nested.mkdir(parents=True)
        (nested / RPM).write_bytes(b"different local RPM")
        (local / ASSET.removesuffix(".tar.gz")).mkdir()
        self.assertEqual(self.invoke("verify", CACHE_HIT="true", CANDIDATE=self.key, MATCHED_KEY=self.key, BUILD_GLIBC=""), {
            "requires": "glibc 2.39 or newer", "checksum": self.checksum, "rpm-checksum": self.rpm_checksum,
            "producer-run": "123", "producer-attempt": "2", "save-key": "",
        })
        with self.assertRaises(ValueError):
            self.invoke("verify", CACHE_HIT="true", CANDIDATE=self.key, MATCHED_KEY=self.key.upper())

    def test_restore_rejects_partial_hits_and_untrusted_scopes(self):
        for target, key in ((X86, self.key), (ARM, self.arm_key)):
            restored = {"PACKAGE_TARGET": target, "CANDIDATE": key, "MATCHED_KEY": key}
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "exact rehearsal key"):
                self.invoke("verify", CACHE_HIT="false", **restored)
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "invalid rehearsal cache key"):
                self.invoke("verify", CACHE_HIT="true", GITHUB_EVENT_NAME="pull_request", GITHUB_REF=PR, **restored)
            preview = key.replace("-release-", "-preview-")
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "invalid rehearsal cache key"):
                self.invoke("verify", CACHE_HIT="true", PACKAGE_TARGET=target, CANDIDATE=preview, MATCHED_KEY=preview)
            result = self.invoke("verify", CACHE_HIT="true", PACKAGE_TARGET=target, CANDIDATE=preview,
                                 MATCHED_KEY=preview, GITHUB_EVENT_NAME="pull_request", GITHUB_REF=PR)
            self.assertEqual(result["save-key"], "")

    def test_exact_restore_rejects_self_consistent_replacements(self):
        for asset, manifest in ((self.archive, self.manifest), (self.rpm, self.rpm_manifest)):
            with self.subTest(asset=asset):
                before = asset.read_bytes()
                self.write_asset(asset, manifest, b"different")
                with self.assertRaisesRegex(ValueError, "does not match the rehearsal key"):
                    self.invoke("verify", CACHE_HIT="true", CANDIDATE=self.key, MATCHED_KEY=self.key)
                self.write_asset(asset, manifest, before)

    def test_manifest_contents(self):
        for manifest, checksum in ((self.manifest, self.checksum), (self.rpm_manifest, self.rpm_checksum)):
            for invalid in (checksum, checksum + "\n\n", checksum + "-other\n", checksum.replace("  ", " *") + "\n"):
                with self.subTest(manifest=manifest, invalid=invalid):
                    manifest.write_text(invalid)
                    with self.assertRaisesRegex(ValueError, manifest.name):
                        self.invoke("verify")
            manifest.write_text(checksum + "\n")

    def test_restore_file_set(self):
        def restore():
            self.invoke("verify", CACHE_HIT="true", CANDIDATE=self.key, MATCHED_KEY=self.key)
        self.rpm_manifest.unlink()
        with self.assertRaisesRegex(ValueError, "expected regular package and checksum files"):
            restore()
        self.rpm_manifest.write_text(self.rpm_checksum + "\n")
        other = self.directory / "other"
        other.touch()
        with self.assertRaisesRegex(ValueError, "unexpected files"):
            restore()
        self.rpm.unlink()
        self.rpm.symlink_to(other.name)
        with self.assertRaisesRegex(ValueError, "symlinks"):
            restore()

    def test_target_is_required_and_closed(self):
        for command in ("lookup", "verify", "handoff-key", "check-handoff-key", "verify-handoff"):
            for target in ("", "linux-arm64", "../../linux-x86_64"):
                with self.subTest(command=command, target=target), self.assertRaisesRegex(ValueError, "PACKAGE_TARGET"):
                    self.invoke(command, PACKAGE_TARGET=target)
            with self.subTest(command=command), patch.dict(os.environ):
                del os.environ["PACKAGE_TARGET"]
                with self.assertRaisesRegex(KeyError, "PACKAGE_TARGET"):
                    self.invoke(command)

    def restore_arm(self, key=None):
        key = self.arm_key if key is None else key
        return self.invoke("verify", PACKAGE_TARGET=ARM, CACHE_HIT="true", CANDIDATE=key, MATCHED_KEY=key, BUILD_GLIBC="")

    def test_arm_exact_restore(self):
        self.assertEqual(self.restore_arm(), {
            "requires": "glibc 2.39 or newer", "checksum": self.arm_checksum, "rpm-checksum": "",
            "producer-run": "124", "producer-attempt": "3", "save-key": "",
        })
        for key in (self.key, self.key.replace(X86, ARM), self.arm_key.replace(SHA, SHA[:7]),
                    self.arm_key.replace(SHA, "b" * 40), self.arm_key + "\ninjected=1"):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "invalid rehearsal cache key"):
                self.restore_arm(key)

    def test_arm_restore_rejects_wrong_arch_digest_and_layout(self):
        self.arm_archive.rename(self.arm_directory / ASSET)
        with self.assertRaisesRegex(ValueError, "expected regular package and checksum files"):
            self.restore_arm()
        (self.arm_directory / ASSET).rename(self.arm_archive)
        self.arm_manifest.rename(self.arm_directory / self.manifest.name)
        with self.assertRaisesRegex(ValueError, "expected regular package and checksum files"):
            self.restore_arm()
        (self.arm_directory / self.manifest.name).rename(self.arm_manifest)
        extra = self.arm_directory / RPM
        extra.write_bytes(self.rpm.read_bytes())
        with self.assertRaisesRegex(ValueError, "unexpected files"):
            self.restore_arm()
        extra.unlink()
        self.write_asset(self.arm_archive, self.arm_manifest, self.archive.read_bytes())
        with self.assertRaisesRegex(ValueError, "does not match the rehearsal key"):
            self.restore_arm()

    def handoff_env(self, target, attempt="1"):
        key = self.invoke("handoff-key", PACKAGE_TARGET=target, GITHUB_RUN_ATTEMPT=attempt)["key"]
        env = {"PACKAGE_TARGET": target, "CHECKSUM": self.checksum if target == X86 else self.arm_checksum,
               "HANDOFF_KEY": key, "MATCHED_KEY": key, "CACHE_HIT": "true"}
        if target == X86:
            env["RPM_CHECKSUM"] = self.rpm_checksum
        return env

    def test_handoffs_for_same_checkout(self):
        with patch.object(cache, "urlopen") as api:
            for target in (X86, ARM):
                with self.subTest(target=target):
                    env = self.handoff_env(target)
                    self.assertEqual(env["HANDOFF_KEY"], f"rex-ox-release-456-1-package-{SHA}-{target}")
                    self.assertEqual(self.invoke("check-handoff-key", **env), {"key": env["HANDOFF_KEY"]})
                    self.assertEqual(self.invoke("verify-handoff", **env), {})
            api.assert_not_called()

    def test_x86_only_handoff(self):
        self.arm_archive.unlink()
        self.arm_manifest.unlink()
        self.arm_directory.rmdir()
        env = self.handoff_env(X86)
        self.assertEqual(self.invoke("verify-handoff", **env), {})
        self.rpm.unlink()
        with self.assertRaisesRegex(ValueError, "expected regular package and checksum files"):
            self.invoke("verify-handoff", **env)

    def test_partial_rerun_uses_each_handoff_jobs_exact_attempt(self):
        for target, producer in ((X86, "1"), (ARM, "2")):
            with self.subTest(target=target):
                env = self.handoff_env(target, attempt=producer) | {"GITHUB_RUN_ATTEMPT": "2"}
                self.assertEqual(self.invoke("check-handoff-key", **env), {"key": env["HANDOFF_KEY"]})
                self.assertEqual(self.invoke("verify-handoff", **env), {})
                other_attempt = "2" if producer == "1" else "1"
                wrong_key = self.handoff_env(target, attempt=other_attempt)["HANDOFF_KEY"]
                with self.assertRaisesRegex(ValueError, "exact release handoff key"):
                    self.invoke("verify-handoff", **(env | {"MATCHED_KEY": wrong_key}))

    def test_handoff_rejects_invalid_context(self):
        env = self.handoff_env(ARM)
        for command in ("handoff-key", "check-handoff-key", "verify-handoff"):
            for invalid in ({"PACKAGE_SHA": SHA[:7]}, {"GITHUB_RUN_ID": "0"}, {"GITHUB_RUN_ATTEMPT": "1\ninjected=1"},
                            {"GITHUB_EVENT_NAME": "workflow_dispatch"}, {"GITHUB_REF": cache.MAIN}):
                with self.subTest(command=command, invalid=invalid), self.assertRaises(ValueError):
                    self.invoke(command, **(env | invalid))

    def test_handoff_rejects_untrusted_job_keys(self):
        env = self.handoff_env(ARM) | {"GITHUB_RUN_ATTEMPT": "2"}
        key = env["HANDOFF_KEY"]
        for invalid in ("", self.key, key.replace(ARM, X86), key.replace(SHA, "b" * 40),
                        key.replace("456-1", "457-1"), key.replace("456-1", "456-3"),
                        key.replace("456-1", "456-01"), key + "\ninjected=1"):
            for command in ("check-handoff-key", "verify-handoff"):
                with self.subTest(command=command, invalid=invalid), self.assertRaisesRegex(ValueError, "this run and checkout"):
                    self.invoke(command, **(env | {"HANDOFF_KEY": invalid, "MATCHED_KEY": invalid}))

    def test_handoff_rejects_wrong_key_or_cache_miss(self):
        env = self.handoff_env(ARM)
        for invalid in ({"CACHE_HIT": ""}, {"CACHE_HIT": "false"}, {"MATCHED_KEY": self.key},
                        {"MATCHED_KEY": env["HANDOFF_KEY"] + "-other"}):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "exact release handoff key"):
                self.invoke("verify-handoff", **(env | invalid))

    def test_handoff_rejects_untrusted_checksums(self):
        for target, asset, manifest in ((X86, self.archive, self.manifest), (X86, self.rpm, self.rpm_manifest),
                                        (ARM, self.arm_archive, self.arm_manifest)):
            with self.subTest(asset=asset):
                env = self.handoff_env(target)
                before = asset.read_bytes()
                asset.write_bytes(b"corrupt")
                with self.assertRaisesRegex(ValueError, manifest.name):
                    self.invoke("verify-handoff", **env)
                self.write_asset(asset, manifest, b"self-consistent replacement")
                with self.assertRaisesRegex(ValueError, "trusted handoff checksums"):
                    self.invoke("verify-handoff", **env)
                self.write_asset(asset, manifest, before)
        for env in (self.handoff_env(ARM) | {"CHECKSUM": self.checksum}, self.handoff_env(X86) | {"RPM_CHECKSUM": ""}):
            with self.subTest(target=env["PACKAGE_TARGET"]), self.assertRaisesRegex(ValueError, "trusted handoff checksums"):
                self.invoke("verify-handoff", **env)

    def test_handoff_rejects_incomplete_or_swapped_file_sets(self):
        for target, manifest in ((X86, self.rpm_manifest), (ARM, self.arm_manifest)):
            env = self.handoff_env(target)
            with self.subTest(target=target):
                before = manifest.read_bytes()
                manifest.unlink()
                with self.assertRaisesRegex(ValueError, "expected regular package and checksum files"):
                    self.invoke("verify-handoff", **env)
                manifest.write_bytes(before)
                extra = manifest.with_name("extra")
                extra.touch()
                with self.assertRaisesRegex(ValueError, "unexpected files"):
                    self.invoke("verify-handoff", **env)
                extra.unlink()
        staging = self.directory.with_name("staging")
        self.directory.rename(staging)
        self.arm_directory.rename(self.directory)
        staging.rename(self.arm_directory)
        for target in (X86, ARM):
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "expected regular package and checksum files"):
                self.invoke("verify-handoff", **self.handoff_env(target))

    def test_handoff_rejects_symlinked_ancestor(self):
        Path("target").rename("elsewhere")
        Path("target").symlink_to("elsewhere", target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "symlinks"):
            self.invoke("verify-handoff", **self.handoff_env(ARM))


if __name__ == "__main__":
    unittest.main()
